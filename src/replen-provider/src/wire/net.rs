//! The live transport: one endpoint policy, `replen-net`'s client, every kind.
//!
//! `SPEC.md` section 7.1 puts one HTTP surface in the harness, and R2.7 built
//! it: `replen-net` checks the address the resolver answered, re-parses and
//! re-pins every redirect hop, bounds a body while it arrives, and redacts
//! every refusal with the values this process resolved. This module is the
//! adapter between that client and the [`Transport`] the provider adapters
//! send through. It adds no policy of its own: an address check here would be a
//! second one to keep right, and the one that ships is the one with the
//! listener tests.
//!
//! # One transport for every kind
//!
//! The protocol a request speaks is the adapter's business: chat completions,
//! responses and messages all leave through this one type, and the only thing
//! that differs between them is the path the adapter appends to the base URL.
//! A per-kind transport would be the second implementation this board has filed
//! more than once, so there is exactly one arm here and no `match` on a kind.
//!
//! # The endpoint policy comes from the entry
//!
//! [`NetTransport::new`] takes the `base_url` an admitted entry named and builds
//! `replen-net`'s allowlist from it: that host, that port, `POST`, and the path
//! prefix the base URL carries. A request the adapter builds for another host,
//! port or path is refused by the client before a name is resolved, which is
//! what makes the policy an endpoint policy rather than a note in a comment.
//!
//! The scheme decides one thing: a plaintext `http` endpoint is admitted only
//! when the entry asked for plaintext, and then only for a caller that also
//! admits the address class -- which is why `local` servers work and a private
//! address still does not.
//!
//! # The response is a file, and then a reader
//!
//! `replen-net` writes a body to an artifact rather than to memory, because a
//! streaming answer can be large and a body nobody bounded is the failure that
//! crate exists to prevent. The adapter wants a `Read`, so this module opens the
//! artifact and hands it over. A file that cannot be opened is a
//! [`crate::replen_net::NetError::Artifact`], not a lost body.
//!
//! The live transport sends through `Client::send_streaming`: the reader yields
//! bytes while the response body is arriving, the cap and credential checks run
//! as it goes, and the filtered body is written to its artifact at EOF. Only
//! the rare buffered `exchange` path waits for the whole response.
//!
//! # The credential is a header the client already knows
//!
//! A live call authenticates with the entry's credential, in the header the
//! adapter declares ([`Auth`]): `Authorization: Bearer` for the `OI` shape,
//! `x-api-key` for the messages API. [`NetTransport::with_credential`] takes the
//! spelling and one closure that both registers the value with
//! `crate::replen_net::Client::with_credential` and answers the reader the transport uses
//! to build the header. One call, so the registration and the value cannot come
//! from different places: a credential the client's filter never learned is a
//! credential a refusal can print, because the pattern filter cannot catch a
//! value whose shape is ordinary.
//!
//! Registration is a **caller contract**, not a property this builder can
//! check: `replen-net` exposes no query for a client's filter, so a closure that
//! answers an unregistered client still compiles. Both shipped call sites
//! register the value they send, and the run's redaction test fails when its
//! registration is deleted; a future caller is expected to do the same.
//!
//! The value itself is never stored here. `replen-provider` does not depend on
//! `replen-secrets`, so this crate cannot hold a `Secret`; the caller that resolved
//! the credential keeps it and hands the transport a reader, and the client's
//! filter holds its own registered copy. One residual is stated rather than
//! hidden: the header line is a plain `String` for the length of a request (the
//! client copies it into its own headers), and only the `Secret` behind the
//! reader is zeroized on drop. A value that never becomes a header is zeroized;
//! the transient wire form is not.
//!
//! # Tests, and the internet
//!
//! The tests in `tests/transport.rs` bind a listener on `127.0.0.1` and drive a
//! real `reqwest` request through a real [`crate::replen_net::Client`] at it. Nothing in
//! this module or its tests dials a name, and the offline gate never sees a
//! socket leave the machine.

use std::path::PathBuf;
use std::time::Duration;

use crate::replen_net::{
    AllowRule, Client, IpPolicy, Method, NetError, NetworkMode, Policy, Request, Target,
};

use crate::replen_provider::transport::HttpMethod;

use crate::replen_provider::error::Error;
use crate::replen_provider::transport::{Auth, HttpRequest, Response, Transport};

/// A transport that sends through `crate::replen_net::Client`.
///
/// Constructed per provider entry, because the policy it enforces is derived
/// from that entry's `base_url`: one transport cannot be talked into another
/// endpoint, which is the property the tests in `tests/transport.rs` assert.
pub struct NetTransport {
    client: Client,
    endpoint: Endpoint,
    credential: Option<Credential>,
}

/// A credential this transport sends, and a reader that answers its value.
///
/// The value is a function rather than a stored `String` for the reason the
/// module documentation gives: this crate cannot own a `Secret`, and it will
/// not keep an unzeroized copy of one.
struct Credential {
    auth: Auth,
    value: Box<dyn Fn() -> String + Send + Sync>,
}

/// The endpoint a policy was derived from, kept for a readable `Debug`.
///
/// It holds the scheme, host, port and path prefix only: a `base_url` may carry
/// a query, and a `Debug` is the first place a query string leaks. Nothing here
/// is rendered from the entry's text as it was written.
struct Endpoint {
    scheme: String,
    host: String,
    port: u16,
    prefix: Option<String>,
}

impl core::fmt::Display for Endpoint {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}://{}:{}", self.scheme, self.host, self.port)?;
        formatter.write_str(self.prefix.as_deref().unwrap_or("/"))
    }
}

impl core::fmt::Debug for NetTransport {
    /// The endpoint, never the entry's text: a query string is a credential's
    /// second home, and `Request`'s own `Debug` is where the redaction lives.
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("NetTransport")
            .field("endpoint", &self.endpoint.to_string())
            .finish_non_exhaustive()
    }
}

impl NetTransport {
    /// Build a transport for `base_url`, in `mode`, writing bodies under
    /// `artifacts`.
    ///
    /// The policy is derived from the URL and nothing else: the host, the port
    /// and the path prefix it names are the endpoint, and no other target is
    /// admitted.
    ///
    /// # Errors
    ///
    /// Whatever [`Target::parse`] refuses about `base_url` - a scheme that is
    /// not `http` or `https`, a user or a password in the URL, a name that is
    /// not a target - and whatever [`Client::new`] refuses about `artifacts`.
    /// The errors are the client's own typed refusals, not a string.
    pub fn new(
        base_url: &str,
        mode: NetworkMode,
        artifacts: impl Into<PathBuf>,
    ) -> Result<Self, NetError> {
        let (policy, endpoint) = policy_for(base_url)?;
        let client = Client::new(policy, mode, artifacts)?;
        Ok(Self {
            client,
            endpoint,
            credential: None,
        })
    }

    /// The same transport, sending `auth` and registering the credential the
    /// closure returns.
    ///
    /// `credential` receives the client and answers with two things: the client
    /// with the value registered through `crate::replen_net::Client::with_credential`, and
    /// a reader that answers the secret for each request. It is one closure so
    /// the two halves are written together and the value is registered where it
    /// is obtained. Registration is a **caller contract**: this builder cannot
    /// inspect the client's filter, because `replen-net` exposes no query for it,
    /// so a closure that answered an unregistered client would compile. Both
    /// shipped call sites register, and the run's redaction test reddens when
    /// its registration is deleted. The closure exists at all because
    /// `Client::with_credential` takes an `crate::replen_secrets::Secret`, which this
    /// crate cannot name without a dependency edge its census does not grant;
    /// the caller that resolved the value is the crate that can register it.
    ///
    /// The reader answers a plain `String` per request, which [`Auth::format`]
    /// turns into the header line. That transient wire form is not zeroized; the
    /// `Secret` the caller keeps behind the reader is.
    ///
    /// # Errors
    ///
    /// None. Registration is the client's own builder; a transport that cannot
    /// hold a credential is not a state this type has.
    #[must_use]
    pub fn with_credential<F>(mut self, auth: Auth, credential: F) -> Self
    where
        F: FnOnce(Client) -> (Client, Box<dyn Fn() -> String + Send + Sync>),
    {
        let (client, value) = credential(self.client);
        self.client = client;
        self.credential = Some(Credential { auth, value });
        self
    }

    /// The same transport, admitting loopback addresses.
    ///
    /// For a server on this machine, which is what the `local` kind means, and
    /// for the listener the tests bind. These are the only two callers the
    /// relaxation has: private, link-local and metadata addresses stay denied,
    /// because they are not a deployment choice.
    #[must_use]
    pub fn with_loopback(mut self) -> Self {
        self.client = self.client.with_ip_policy(IpPolicy::with_loopback());
        self
    }

    /// The same transport, bounding one exchange by `deadline`.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.client = self.client.with_deadline(deadline);
        self
    }

    /// Whether `base_url` is an endpoint this transport can enforce a policy
    /// for.
    ///
    /// The same policy [`NetTransport::new`] derives, without building the
    /// client: `replen models explain` asks this so the report can say "wired" only
    /// when a run would get past the endpoint, and it must not create an
    /// artifact directory to answer.
    ///
    /// Both halves of the derivation are checked. `Target::parse` accepts a
    /// legal FQDN with a trailing dot and a bare `*` as a host; the allowlist
    /// refuses both, and it is the allowlist a request is actually held to. A
    /// report that validated only the URL would print "wired" for an entry the
    /// run refuses at `AllowRule::host`.
    ///
    /// # Errors
    ///
    /// Whatever [`Target::parse`] refuses, and whatever [`AllowRule::host`]
    /// refuses about the host pattern it produced, typed.
    pub fn check_base_url(base_url: &str) -> Result<(), NetError> {
        policy_for(base_url).map(|_| ())
    }

    /// Send one request and keep the client's typed refusal.
    ///
    /// [`Transport::send`] must answer in the adapter's error vocabulary; this
    /// method is the typed half, and [`NetTransport::send`] wraps it as
    /// [`Error::Net`] rather than flattening it to a string. A caller that needs
    /// to branch on `net.blocked` against `net.timeout` reads the variant.
    ///
    /// # Errors
    ///
    /// Every refusal in [`NetError`], already redacted by the client, and
    /// [`NetError::Artifact`] when the body was written but could not be opened.
    pub fn exchange(&self, request: &HttpRequest) -> Result<Response, NetError> {
        let sent = self.signed_request(request);
        let answer = self.client.send(&with_body(request, sent))?;
        let artifact = answer.body();
        let file = std::fs::File::open(artifact.path()).map_err(|error| NetError::Artifact {
            path: artifact.path().to_path_buf(),
            message: error.to_string(),
        })?;
        Ok(Response::new(
            answer.status(),
            response_headers(answer.headers()),
            Box::new(file),
        ))
    }

    /// Send one request and hand back the body reader while it is still
    /// arriving.
    ///
    /// The client still applies the endpoint policy, the cap, the redaction
    /// filter and the artifact write; this method only avoids waiting for the
    /// whole body before the adapter can start parsing it.
    ///
    /// # Errors
    ///
    /// The same refusals as [`NetTransport::exchange`], and the body reader
    /// surfaces a refusal found while streaming as an [`std::io::Error`] whose
    /// inner error is the typed [`NetError`].
    pub fn exchange_streaming(&self, request: &HttpRequest) -> Result<Response, NetError> {
        let sent = self.signed_request(request);
        let answer = self.client.send_streaming(&with_body(request, sent))?;
        Ok(Response::new(
            answer.status(),
            response_headers(answer.headers()),
            answer.into_body(),
        ))
    }

    /// Build the request with the adapter's credential header attached.
    fn signed_request(&self, request: &HttpRequest) -> Request {
        let method = match request.method() {
            HttpMethod::Get => Method::Get,
            HttpMethod::Post => Method::Post,
        };
        let mut sent = Request::new(method, request.url());
        for (name, value) in request.headers() {
            sent = sent.header(name, value);
        }
        // The adapter's header, on every request: a live call authenticates
        // with the entry's credential, and the client's filter already holds
        // the value this line is built from. The line is a plain `String` for
        // the exchange; the zeroized copy is the caller's `Secret`, not the
        // wire form.
        if let Some(credential) = &self.credential {
            let value = (credential.value)();
            sent = sent.header(credential.auth.name(), &credential.auth.format(&value));
        }
        sent
    }
}

/// Add the request body when there is one; a `GET` carries none.
fn with_body(request: &HttpRequest, sent: Request) -> Request {
    if request.method() == HttpMethod::Get {
        sent
    } else {
        sent.body(request.body().to_vec())
    }
}

fn response_headers(headers: &crate::replen_net::Headers) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

impl Transport for NetTransport {
    fn send(&self, request: HttpRequest) -> Result<Response, Error> {
        // The client's refusal stays typed. Its `code` decides whether a retry
        // can help - `net.blocked` cannot, `net.timeout` can - and a string
        // would lose that at exactly the boundary where the retry loop reads
        // it.
        self.exchange_streaming(&request).map_err(Error::Net)
    }
}

/// The one policy both the constructor and the report derive from `base_url`.
///
/// Shared rather than repeated, and that is the point: `check_base_url` says
/// "wired" on the strength of this answer and `NetTransport::new` builds its
/// client from the same one, so the report cannot pass a URL the constructor
/// would refuse. The failure this function exists to prevent is a check that
/// stops at `Target::parse`: a legal FQDN with a trailing dot, or a bare `*`,
/// parses there and is refused by [`AllowRule::host`].
fn policy_for(base_url: &str) -> Result<(Policy, Endpoint), NetError> {
    let endpoint = Endpoint::parse(base_url)?;
    let mut rule = AllowRule::host(&endpoint.host)?.port(endpoint.port);
    if let Some(prefix) = &endpoint.prefix {
        rule = rule.path_prefix(prefix);
    }
    // Providers need POST for completions and GET for model discovery; the
    // host, port and path prefix still come from the base URL.
    let mut policy = Policy::deny_all()
        .allow_method(Method::Get)
        .allow_method(Method::Post)
        .allow(rule);
    if endpoint.scheme == "http" {
        // The entry asked for plaintext, so the policy admits exactly that
        // scheme. Whether the *address* may be reached is `IpPolicy`'s
        // decision, and the default is still the strict one.
        policy = policy.allow_http();
    }
    Ok((policy, endpoint))
}

impl Endpoint {
    /// Parse `base_url` into the four things a policy needs.
    fn parse(base_url: &str) -> Result<Self, NetError> {
        let target = Target::parse(base_url)?;
        // `Target::path` carries the query; a policy prefix is a path, and a
        // base URL with a query is an entry that will send a strange request
        // rather than a credential this module should copy into a rule.
        let path = target.path().split('?').next().unwrap_or("");
        let prefix = path.trim_end_matches('/');
        Ok(Self {
            scheme: target.scheme().to_owned(),
            host: target.host().to_owned(),
            port: target.port(),
            prefix: (!prefix.is_empty()).then(|| prefix.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Endpoint, NetTransport};
    use crate::replen_net::{NetError, NetworkMode};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_endpoint_is_the_scheme_the_host_the_port_and_the_path() -> Fallible {
        let endpoint = Endpoint::parse("https://api.example/v1/")?;
        assert_eq!(endpoint.host, "api.example");
        assert_eq!(endpoint.port, 443);
        assert_eq!(endpoint.scheme, "https");
        assert_eq!(endpoint.prefix.as_deref(), Some("/v1"));
        assert_eq!(endpoint.to_string(), "https://api.example:443/v1");
        Ok(())
    }

    #[test]
    fn a_base_url_with_no_path_governs_the_whole_host() -> Fallible {
        let endpoint = Endpoint::parse("https://api.example")?;
        assert_eq!(endpoint.prefix, None);
        assert_eq!(endpoint.to_string(), "https://api.example:443/");
        Ok(())
    }

    #[test]
    fn a_base_url_that_is_not_an_http_target_is_refused_typed() {
        // Both refusals happen in `Target::parse`, before `Client::new`, so the
        // path the constructor was handed is never created.
        let refused = NetTransport::new("api.example/v1", NetworkMode::Off, "/tmp/opencode/x");
        assert!(
            matches!(refused, Err(NetError::Malformed { .. })),
            "{refused:?}"
        );
        let refused = NetTransport::new(
            "https://user:secret@api.example/v1",
            NetworkMode::Off,
            "/tmp/opencode/x",
        );
        assert!(
            matches!(refused, Err(NetError::UserInfoDenied { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn a_host_the_allowlist_refuses_is_refused_by_the_report_too() {
        // Both hosts parse as targets and are refused by `AllowRule::host`: a
        // legal FQDN with a trailing dot, and a bare `*`. The report asks
        // `check_base_url`, and it must reach the same answer as the
        // constructor; a check that stopped at `Target::parse` printed "wired"
        // for an entry a run refuses.
        for host in ["https://api.example./v1", "https://*/v1"] {
            let checked = NetTransport::check_base_url(host);
            assert!(
                matches!(checked, Err(NetError::Malformed { .. })),
                "{host}: {checked:?}"
            );
        }
    }

    #[test]
    fn a_refused_base_url_creates_no_artifact_directory() -> Fallible {
        let artifacts = crate::replen_testkit::TempDir::new("net-refused-base-url")?;
        let path = artifacts.join("http");
        for host in ["https://api.example./v1", "https://*/v1"] {
            let refused = NetTransport::new(host, NetworkMode::Off, path.clone());
            assert!(
                matches!(refused, Err(NetError::Malformed { .. })),
                "{host}: {refused:?}"
            );
            assert!(
                !path.exists(),
                "{host} must be refused before the artifact directory is created"
            );
        }
        Ok(())
    }
}
