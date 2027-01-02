//! The docs.rs source, driven through `replen-net`'s real client and a scripted
//! transport: no socket is opened.
//!
//! The point of these cases is the wiring R2.7's review found missing: a
//! transport that is never exercised is a line that can be deleted with the
//! suite green. The client here is the real `replen_base::replen_net::Client`, with its policy,
//! resolver, artifact writer and redirect handling; only the wire is replaced,
//! so the test proves `NetTransport` calls the client and reads the artifact the
//! client wrote.
//!
//! The success case sends the **recorded** docs.rs body - the real zstd frame,
//! 117 927 bytes, captured from `https://docs.rs/crate/serde/1.0.229/json`. A
//! hand-written JSON body was the defect a review found: it agreed with the
//! parser's assumptions (raw JSON, string signatures, no `crate_id`) and so
//! proved none of them. See `tests/fixtures/README.md` for the provenance.

mod support;

use std::error::Error;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use replen_base::replen_docs::{
    DocsRs, DocumentSource, NetTransport, SourceError, docs_rs_endpoint,
};
use replen_base::replen_net::{
    AllowRule, Client, Headers, NetError, NetworkMode, Policy, Resolver, Transport,
    TransportResponse, WireRequest,
};
use replen_base::replen_testkit::TempDir;

/// The real docs.rs response for serde 1.0.229, exactly as the service sent it.
const SERDE_1_0_229: &[u8] = include_bytes!("fixtures/serde-1.0.229.json.zst");

/// One canned answer, and the record of what reached it.
struct ScriptedTransport {
    status: u16,
    body: Vec<u8>,
    calls: AtomicUsize,
    targets: Mutex<Vec<String>>,
}

impl ScriptedTransport {
    fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            calls: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn targets(&self) -> Vec<String> {
        self.targets
            .lock()
            .map_or_default(|targets| targets.clone())
    }
}

impl Transport for ScriptedTransport {
    fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut targets) = self.targets.lock() {
            targets.push(request.target.to_string());
        }
        Ok(TransportResponse {
            status: self.status,
            headers: Headers::new(),
            body: Box::new(Cursor::new(self.body.clone())),
        })
    }
}

/// Resolves every name to one public address, so the client's address check
/// passes without a DNS query.
struct PublicResolver;

impl Resolver for PublicResolver {
    fn resolve(&self, _host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
        Ok(vec![SocketAddr::from(([93, 184, 216, 34], port))])
    }
}

fn client(
    dir: &TempDir,
    transport: Arc<ScriptedTransport>,
    mode: NetworkMode,
) -> Result<Client, NetError> {
    let policy = Policy::deny_all().allow(AllowRule::host("docs.rs")?);
    Ok(Client::new(policy, mode, dir.path())?
        .with_resolver(Arc::new(PublicResolver))
        .with_transport(transport))
}

/// A source over the real client and one recorded body.
fn recorded_source(
    dir: &TempDir,
    body: &[u8],
) -> Result<(DocsRs<NetTransport>, Arc<ScriptedTransport>), Box<dyn Error>> {
    let transport = Arc::new(ScriptedTransport::new(200, body));
    let source = DocsRs::new(NetTransport::new(client(
        dir,
        transport.clone(),
        NetworkMode::On,
    )?));
    Ok((source, transport))
}

#[test]
fn docs_rs_endpoint_names_the_pinned_version() -> Result<(), Box<dyn Error>> {
    let package = support::id("nix", "0.31.4")?;
    assert_eq!(
        docs_rs_endpoint(&package)?,
        "https://docs.rs/crate/nix/0.31.4/json"
    );
    Ok(())
}

#[test]
fn a_bad_package_name_is_refused_before_a_url_exists() -> Result<(), Box<dyn Error>> {
    let package = support::id("a/b", "1.0.0")?;
    match docs_rs_endpoint(&package) {
        Err(SourceError::InvalidPackage { reason, .. }) => {
            assert!(reason.contains("URL path segment"), "{reason}");
        }
        other => panic!("expected an invalid-package refusal, got {other:?}"),
    }
    Ok(())
}

#[test]
fn the_recorded_body_parses_through_the_one_http_client() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-recorded")?;
    let (source, transport) = recorded_source(&dir, SERDE_1_0_229)?;

    let document = source.document(&support::id("serde", "1.0.229")?)?;
    assert_eq!(document.documented_version, "1.0.229");
    assert_eq!(transport.calls(), 1, "the client was not driven");
    let targets = transport.targets();
    assert_eq!(targets.len(), 1, "the client made {targets:?}");
    assert!(
        targets[0].starts_with("https://docs.rs")
            && targets[0].contains("/crate/serde/1.0.229/json"),
        "the request did not carry the docs.rs endpoint: {}",
        targets[0]
    );

    // The service's encoding: a raw-JSON reader refuses this body, and the
    // decompressed document holds 95 rows rather than the 1138 paths it lists.
    assert_eq!(
        document.entries.len(),
        95,
        "the crate's own surface is 89 paths plus 6 re-exports"
    );

    // Finding 3: the paths table is mostly foreign. Not one foreign path may be
    // a row of this document.
    for entry in &document.entries {
        assert!(
            entry.path == "serde" || entry.path.starts_with("serde::"),
            "a path from another crate was indexed as serde's: {}",
            entry.path
        );
    }
    for foreign in ["core", "std", "alloc", "addr2line", "gimli", "memchr"] {
        assert!(
            !document
                .entries
                .iter()
                .any(|entry| entry.path.starts_with(&format!("{foreign}::"))),
            "{foreign} symbols survived the crate_id filter"
        );
    }

    // The crate's own re-exports are its public surface; rustdoc records only
    // the canonical path, so the reader follows the `use` items.
    for path in [
        "serde::Serialize",
        "serde::Deserialize",
        "serde::ser::Serialize",
        "serde::de::Deserialize",
        "serde::de::IgnoredAny",
    ] {
        assert!(
            document.entries.iter().any(|entry| entry.path == path),
            "the re-export {path} is missing from the crate's surface"
        );
    }

    // Finding 2: every real signature is structured, and the rows now state
    // them. serde 1.0.229 has 8 functions in its own paths table.
    let signed: Vec<&str> = document
        .entries
        .iter()
        .filter(|entry| entry.signature.is_some())
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(
        signed.len(),
        8,
        "the structured signatures were not rendered: {signed:?}"
    );
    let skip_field = document
        .entries
        .iter()
        .find(|entry| entry.path == "serde::ser::SerializeStruct::skip_field")
        .ok_or("the trait method is missing")?;
    assert_eq!(
        skip_field.signature.as_deref(),
        Some(
            "fn skip_field(&mut self, key: &'static str) -> Result<(), <Self as SerializeStruct>::Error>"
        ),
        "the rendered signature does not match the recorded document"
    );
    Ok(())
}

#[test]
fn the_recorded_body_states_its_own_version() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-version")?;
    let (source, _) = recorded_source(&dir, SERDE_1_0_229)?;

    // The pin is deliberately not the body's version: a source that echoed the
    // pin back as `documented_version` would make a real mismatch unreportable.
    let document = source.document(&support::id("serde", "9.9.9")?)?;
    assert_eq!(
        document.documented_version, "1.0.229",
        "the source repeated the pin instead of reading the document's crate_version"
    );
    Ok(())
}

#[test]
fn a_404_is_no_documentation_with_a_reason() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-404")?;
    let transport = Arc::new(ScriptedTransport::new(404, b"not found".to_vec()));
    let source = DocsRs::new(NetTransport::new(client(&dir, transport, NetworkMode::On)?));

    match source.document(&support::id("nix", "9.9.9")?) {
        Err(SourceError::NoDocumentation { reason, .. }) => {
            assert!(reason.contains("404"), "{reason}");
            assert!(reason.contains("docs.rs"), "{reason}");
        }
        other => panic!("expected no-documentation, got {other:?}"),
    }
    Ok(())
}

#[test]
fn an_error_page_is_not_an_empty_crate() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-html")?;
    let transport = Arc::new(ScriptedTransport::new(200, b"<html>proxy</html>".to_vec()));
    let source = DocsRs::new(NetTransport::new(client(&dir, transport, NetworkMode::On)?));

    match source.document(&support::id("nix", "0.31.4")?) {
        Err(SourceError::Malformed { reason, .. }) => {
            assert!(reason.contains("not JSON"), "{reason}");
        }
        other => panic!("expected a malformed refusal, got {other:?}"),
    }
    Ok(())
}

#[test]
fn a_truncated_zstd_frame_is_malformed_not_an_empty_crate() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-truncated")?;
    let (source, _) = recorded_source(&dir, &SERDE_1_0_229[..64])?;

    match source.document(&support::id("serde", "1.0.229")?) {
        Err(SourceError::Malformed { reason, .. }) => {
            assert!(reason.contains("zstd"), "{reason}");
        }
        other => panic!("expected a zstd refusal, got {other:?}"),
    }
    Ok(())
}

#[test]
fn a_network_off_client_is_unreachable_with_the_reason() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("docs-source-off")?;
    let policy = Policy::deny_all();
    let off = Client::new(policy, NetworkMode::Off, dir.path())?;
    let source = DocsRs::new(NetTransport::new(off));

    match source.document(&support::id("nix", "0.31.4")?) {
        Err(SourceError::Unreachable { reason, .. }) => {
            assert!(reason.contains("network mode is off"), "{reason}");
        }
        other => panic!("expected an unreachable refusal, got {other:?}"),
    }
    Ok(())
}
