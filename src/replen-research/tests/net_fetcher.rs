//! The `replen-net` transport: the status, the body and the policy, end to end.
//!
//! The unit tests in `sources.rs` drive a canned [`Fetcher`], which proves the
//! parsing and the degradation logic but never the transport the crate ships.
//! This suite drives the real [`NetFetcher`] over `replen-net`'s client with a
//! scripted `Transport` and a fixed resolver: the policy, the address check, the
//! body artifact and the read-back all run, and the network is never touched.
//!
//! The three properties a source depends on are asserted here: a 2xx answer
//! carries its status and body, a 404 is an answer rather than a transport
//! failure (so it can become a typed `not_found`), and a host the policy does
//! not allow is refused before the transport is called.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::io::{Cursor, Read};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use replen_base::replen_net::{
    AllowRule, Client, Headers, Method, NetError, NetworkMode, Policy, Resolver, Transport,
    TransportResponse, WireRequest,
};
use replen_base::replen_research::http::{Fetcher, NetFetcher};
use replen_base::replen_testkit::TempDir;

/// A transport that answers one canned response and counts its calls.
struct Scripted {
    status: u16,
    body: Vec<u8>,
    calls: AtomicUsize,
}

impl Scripted {
    fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            calls: AtomicUsize::new(0),
        }
    }
}

impl Transport for Scripted {
    fn send(&self, _request: &WireRequest) -> Result<TransportResponse, NetError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(TransportResponse {
            status: self.status,
            headers: Headers::new(),
            body: Box::new(Cursor::new(self.body.clone())) as Box<dyn Read + Send>,
        })
    }
}

/// A resolver that answers one public address for every name.
struct Fixed(Vec<IpAddr>);

impl Resolver for Fixed {
    fn resolve(&self, _host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
        Ok(self
            .0
            .iter()
            .map(|address| SocketAddr::new(*address, port))
            .collect())
    }
}

/// The policy the crate's own constructor builds, for one source host.
fn policy() -> Result<Policy, Box<dyn std::error::Error>> {
    Ok(Policy::deny_all()
        .allow(AllowRule::host("api.crossref.org")?)
        .allow_method(Method::Get))
}

/// The transport, over a client that never dials.
fn fetcher(
    dir: &TempDir,
    status: u16,
    body: impl Into<Vec<u8>>,
) -> Result<(NetFetcher, Arc<Scripted>), Box<dyn std::error::Error>> {
    let artifacts = dir.join("artifacts");
    fetcher_at(dir, &artifacts, status, body)
}

/// The same transport, with the artifact directory placed by the caller.
fn fetcher_at(
    dir: &TempDir,
    artifacts: &Path,
    status: u16,
    body: impl Into<Vec<u8>>,
) -> Result<(NetFetcher, Arc<Scripted>), Box<dyn std::error::Error>> {
    let scripted = Arc::new(Scripted::new(status, body));
    let client = Client::new(policy()?, NetworkMode::On, artifacts)?
        .with_resolver(Arc::new(Fixed(vec![IpAddr::V4(Ipv4Addr::new(
            93, 184, 216, 34,
        ))])))
        .with_transport(Arc::clone(&scripted));
    Ok((
        NetFetcher::new(policy()?, NetworkMode::On, dir.path(), artifacts).with_client(client),
        scripted,
    ))
}

#[test]
fn a_net_fetch_answers_the_status_and_the_body() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("research-net-body")?;
    let (fetcher, scripted) = fetcher(&dir, 200, "{\"ok\":true}")?;
    let answer = fetcher.get(
        "https://api.crossref.org/works/10.1145/x",
        "application/json",
    )?;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, "{\"ok\":true}");
    assert_eq!(scripted.calls.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn the_body_artifact_is_removed_once_it_is_read() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("research-net-artifact")?;
    let (fetcher, _) = fetcher(&dir, 200, "{}")?;
    fetcher.get(
        "https://api.crossref.org/works/10.1145/x",
        "application/json",
    )?;
    let left = std::fs::read_dir(dir.join("artifacts"))?.count();
    assert_eq!(left, 0, "the body was an input, not an answer to keep");
    Ok(())
}

#[test]
fn an_artifact_directory_that_resolves_outside_the_workspace_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // `Client::new` calls `create_dir_all`, which follows a link in a mid-path
    // component. `<marker>/research` is one component whether it is a directory or a
    // link, so a link out of the workspace made the artifact directory
    // `<outside>/http`, and a real body landed at `<outside>/http/body-0.bin`.
    // The store refuses that exact link; this is the crate's other writer into
    // `<marker>/research`, and it handed the path over unchecked.
    let dir = TempDir::new("research-net-artifact-escape")?;
    let elsewhere = TempDir::new("research-net-artifact-escape-outside")?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
    std::os::unix::fs::symlink(
        elsewhere.path(),
        dir.join(WORKSPACE_MARKER).join("research"),
    )?;
    let artifacts = dir.join(WORKSPACE_MARKER).join("research/http");
    let fetcher = NetFetcher::new(policy()?, NetworkMode::Off, dir.path(), &artifacts);
    let refused = fetcher.get(
        "https://api.crossref.org/works/10.1145/x",
        "application/json",
    );
    // The escape first: with the guard gone the client creates the directory
    // and this is the line that fires.
    assert!(
        !elsewhere.join("http").exists(),
        "the client created the artifact directory outside the workspace"
    );
    let error = refused
        .err()
        .ok_or("an artifact directory outside the workspace must be refused")?;
    assert_eq!(error.code(), "research-internal", "{error}");
    assert!(
        error.to_string().contains("outside the workspace"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_dangling_artifact_directory_link_is_refused_before_it_is_created()
-> Result<(), Box<dyn std::error::Error>> {
    // A link to a target that does not exist yet is still a link. The nearest
    // existing ancestor of `<ws>/<marker>/research/http` is `<ws>/<marker>`, so a resolver
    // that stopped there read the path as `<ws>/<marker>/research/http` - contained
    // by spelling, an escape by behaviour - and `create_dir_all` then created
    // `<outside>/not-yet/http` through the link.
    let dir = TempDir::new("research-net-dangling")?;
    let elsewhere = TempDir::new("research-net-dangling-outside")?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
    let target = elsewhere.join("not-yet");
    std::os::unix::fs::symlink(&target, dir.join(WORKSPACE_MARKER).join("research"))?;
    let artifacts = dir.join(WORKSPACE_MARKER).join("research/http");
    let fetcher = NetFetcher::new(policy()?, NetworkMode::Off, dir.path(), &artifacts);
    let refused = fetcher.get(
        "https://api.crossref.org/works/10.1145/x",
        "application/json",
    );
    assert!(
        !target.exists(),
        "the client created the link's target outside the workspace"
    );
    let error = refused
        .err()
        .ok_or("a dangling artifact link must be refused")?;
    assert_eq!(error.code(), "research-internal", "{error}");
    assert!(
        error.to_string().contains("outside the workspace"),
        "{error}"
    );
    Ok(())
}

#[test]
fn an_artifact_directory_link_inside_the_workspace_is_allowed()
-> Result<(), Box<dyn std::error::Error>> {
    // The control for the test above: the rule is "resolves outside", not "no
    // links". A link that resolves inside the workspace is a tree this
    // workspace owns, and refusing it would be a different rule.
    let dir = TempDir::new("research-net-link-inside")?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
    let inside = dir.join("artifacts-elsewhere");
    std::fs::create_dir_all(&inside)?;
    std::os::unix::fs::symlink(&inside, dir.join(WORKSPACE_MARKER).join("research"))?;
    let artifacts = dir.join(WORKSPACE_MARKER).join("research/http");
    let (fetcher, _) = fetcher_at(&dir, &artifacts, 200, "{}")?;
    let answer = fetcher.get(
        "https://api.crossref.org/works/10.1145/x",
        "application/json",
    )?;
    assert_eq!(answer.status, 200);
    assert!(
        inside.join("http").is_dir(),
        "an artifact directory inside the workspace was refused"
    );
    Ok(())
}

#[test]
fn a_body_that_is_not_utf8_is_refused_and_its_artifact_removed()
-> Result<(), Box<dyn std::error::Error>> {
    // The read failed before the removal, so the one answer that could not be
    // parsed was the one artifact that stayed behind.
    let dir = TempDir::new("research-net-non-utf8")?;
    let (fetcher, _) = fetcher(&dir, 200, vec![0xff, 0xfe, 0x00])?;
    let error = fetcher
        .get(
            "https://api.crossref.org/works/10.1145/x",
            "application/json",
        )
        .err()
        .ok_or("a body that is not UTF-8 must be refused")?;
    assert_eq!(error.code(), "research-unavailable", "{error}");
    let left = std::fs::read_dir(dir.join("artifacts"))?.count();
    assert_eq!(left, 0, "the artifact of a refused body was left behind");
    Ok(())
}

#[test]
fn a_404_is_an_answer_rather_than_a_transport_failure() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("research-net-404")?;
    let (fetcher, _) = fetcher(&dir, 404, "")?;
    let answer = fetcher.get(
        "https://api.crossref.org/works/10.1145/missing",
        "application/json",
    )?;
    assert_eq!(answer.status, 404);
    Ok(())
}

#[test]
fn a_host_the_policy_denies_never_reaches_the_transport() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new("research-net-denied")?;
    let (fetcher, scripted) = fetcher(&dir, 200, "{}")?;
    let error = fetcher
        .get("https://example.com/x", "application/json")
        .err()
        .ok_or("a host outside the allowlist must be refused")?;
    assert_eq!(error.code(), "research-unavailable");
    assert_eq!(
        scripted.calls.load(Ordering::Relaxed),
        0,
        "the policy runs before the transport"
    );
    Ok(())
}
