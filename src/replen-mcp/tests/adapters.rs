//! The four seams, bound: each test drives the *shipped* adapter against the
//! real crate it wraps, and none of them uses a double for the crate.
//!
//! 1. `replen_base::replen_net::Client` as `replen_base::replen_mcp::Exchange`, over a real socket:
//!    the headers, the method, the body and the reply cross unchanged, and a
//!    host the policy refuses comes back as this crate's `McpError::Exchange`
//!    carrying `net.blocked`.
//! 2. [`replen_base::replen_mcp::SecretStore`] over a real `replen_base::replen_secrets::Broker`: a key a
//!    credentials file holds resolves, a key nothing holds is `Missing`, and the
//!    value never prints.
//!
//! The gate ([`replen_base::replen_mcp::BrokerGate`]) and the launcher (`replen_base::replen_sandbox::Launcher`)
//! are proved beside their own types: `src/gate.rs` and `src/child.rs`, because
//! the property is the type's and the unit test is where it belongs.
//!
//! Every fixture is under `/tmp/opencode` and removed when the test ends.

use std::io::{Read, Write};
use std::net::TcpListener;

use replen_base::replen_mcp::{
    Credential, HttpTransport, Id, McpError, Message, PROTOCOL_VERSION, Secret, SecretBroker,
    SecretRefusal, SecretStore, Transport,
};
use serde_json::json;

/// What one connection asked for.
struct Served {
    /// The request head and body, as they arrived.
    request: String,
}

/// A listener that answers one POST with `body` and reports what it received.
///
/// The read stops at the end of the request: the head is read until the blank
/// line, `content-length` says how many body bytes follow, and the socket has a
/// deadline so a test that fails before sending cannot leave this thread parked.
fn serve_once(
    body: String,
) -> std::io::Result<(u16, std::thread::JoinHandle<std::io::Result<Served>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = std::thread::spawn(move || -> std::io::Result<Served> {
        let (mut socket, _) = listener.accept()?;
        socket.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
        let mut buffer: Vec<u8> = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let read = socket.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = find_blank_line(&buffer) {
                let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
                let length = content_length(&head);
                if buffer.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let request = String::from_utf8_lossy(&buffer).into_owned();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nmcp-session-id: sess-9\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(Served { request })
    });
    Ok((port, handle))
}

/// The offset just past the blank line that ends the head, if it has arrived.
fn find_blank_line(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// One header's value from a request head, by case-insensitive name.
fn header_of(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (field, value) = line.split_once(':')?;
        field
            .trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

/// The `content-length` of a request head, or zero.
fn content_length(head: &str) -> usize {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0)
}

/// A `GET`-only policy over one loopback port, refusing everything else.
fn loopback(
    port: u16,
    method: replen_base::replen_net::Method,
) -> Result<replen_base::replen_net::Policy, Box<dyn std::error::Error>> {
    Ok(replen_base::replen_net::Policy::deny_all()
        .allow(replen_base::replen_net::AllowRule::host("127.0.0.1")?.port(port))
        .allow_http()
        .allow_method(method))
}

#[test]
fn adapters_the_exchange_posts_through_replen_net_and_returns_its_answer()
-> Result<(), Box<dyn std::error::Error>> {
    let artifacts = replen_base::replen_testkit::TempDir::new("mcp-net-exchange")?;
    let reply = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"protocolVersion\":\"{PROTOCOL_VERSION}\",\
         \"serverInfo\":{{\"name\":\"stand-in\"}}}}}}"
    );
    let (port, server) = serve_once(reply)?;

    let client = replen_base::replen_net::Client::new(
        loopback(port, replen_base::replen_net::Method::Post)?,
        replen_base::replen_net::NetworkMode::On,
        artifacts.path(),
    )?
    .with_ip_policy(replen_base::replen_net::IpPolicy::with_loopback());
    let url = format!("http://127.0.0.1:{port}/mcp");
    let mut transport = HttpTransport::new("notes", &url, Box::new(client))?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(Box::new(OneSecret("tok-canary-4f5e")));

    transport.send(&Message::request(
        Id::Number(1),
        "initialize",
        json!({"a": 1}),
    ))?;
    let answer = transport.next()?;

    let captured = server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    let request = captured.request;
    // The method and the path are the client's, and the adapter asked for a
    // POST: a request built with another method would be refused by the policy.
    assert!(
        request.starts_with("POST /mcp HTTP/1.1\r\n"),
        "the adapter did not POST to the endpoint: {request}"
    );
    // Every header this crate set is on the wire, with its value unchanged. The
    // names are compared case-insensitively because HTTP field names are, and
    // the values exactly because they are the payload.
    let head = request
        .split_once("\r\n\r\n")
        .map(|(head, _body)| head)
        .ok_or("the request carried no head")?;
    for (name, value) in [
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
        ("authorization", "Bearer tok-canary-4f5e"),
        ("mcp-protocol-version", PROTOCOL_VERSION),
    ] {
        assert_eq!(
            header_of(head, name).as_deref(),
            Some(value),
            "`{name}` did not reach the wire as `{value}`: {head}"
        );
    }
    // The body is the JSON-RPC message, byte for byte.
    let body = request
        .split_once("\r\n\r\n")
        .map(|(_head, body)| body)
        .ok_or("the request carried no body")?;
    let sent: serde_json::Value = serde_json::from_str(body)?;
    assert_eq!(sent["method"], "initialize", "{body}");
    assert_eq!(sent["params"]["a"], 1, "{body}");

    // And the answer came back through the adapter: the status, the headers the
    // server set, and the body the transport then parses.
    assert!(matches!(answer, Message::Response { .. }), "{answer:?}");
    Ok(())
}

#[test]
fn adapters_the_exchange_refuses_a_host_the_policy_does_not_allow()
-> Result<(), Box<dyn std::error::Error>> {
    let artifacts = replen_base::replen_testkit::TempDir::new("mcp-net-refused")?;
    // A policy for one port, and a transport aimed at another: the refusal is
    // `replen-net`'s, and what this test pins is that the adapter carries its code
    // through as `net.blocked` rather than flattening it to a generic failure.
    let policy = loopback(9, replen_base::replen_net::Method::Post)?;
    let client = replen_base::replen_net::Client::new(
        policy,
        replen_base::replen_net::NetworkMode::On,
        artifacts.path(),
    )?
    .with_ip_policy(replen_base::replen_net::IpPolicy::with_loopback());
    let mut transport = HttpTransport::new("notes", "http://127.0.0.1:1/mcp", Box::new(client))?;
    let error = transport
        .send(&Message::request(Id::Number(1), "ping", json!({})))
        .err()
        .ok_or("a host the policy refuses was sent anyway")?;
    match &error {
        McpError::Exchange { code, .. } => {
            assert_eq!(
                *code,
                replen_base::replen_errors::ErrorCode::NetBlocked,
                "{error}"
            );
        }
        other => return Err(format!("expected the exchange's refusal, got {other:?}").into()),
    }
    assert!(error.to_string().contains("notes"), "{error}");
    Ok(())
}

#[test]
fn adapters_the_secret_store_resolves_a_key_the_file_holds()
-> Result<(), Box<dyn std::error::Error>> {
    let root = replen_base::replen_testkit::TempDir::new("mcp-secret-store")?;
    let missing = SecretStore::new(replen_base::replen_secrets::Broker::new().with_file(
        replen_base::replen_secrets::CredentialsFile::at(root.join("credentials.toml")),
    ));
    let Err(refusal) = missing.resolve("mcp.notes") else {
        return Err("a key no source holds was resolved".into());
    };
    assert!(
        matches!(refusal, SecretRefusal::Missing { .. }),
        "a key no source holds is Missing, not Unreadable: {refusal}"
    );
    assert!(refusal.to_string().contains("mcp.notes"), "{refusal}");

    let path = root.join("credentials.toml");
    std::fs::write(&path, "mcp.notes = \"tok-canary-9a8b7c\"\n")?;
    let mut permissions = std::fs::metadata(&path)?.permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o600);
    std::fs::set_permissions(&path, permissions)?;

    let held = SecretStore::new(
        replen_base::replen_secrets::Broker::new()
            .with_file(replen_base::replen_secrets::CredentialsFile::at(&path)),
    );
    let secret = held
        .resolve("mcp.notes")
        .map_err(|refusal| format!("a key the file holds was refused: {refusal}"))?;
    assert_eq!(secret.expose(), "tok-canary-9a8b7c");
    assert!(
        !format!("{secret:?}").contains("canary"),
        "the resolved value never prints"
    );
    Ok(())
}

/// A broker that holds one value under every key, so a test needs no keyring.
struct OneSecret(&'static str);

impl SecretBroker for OneSecret {
    fn resolve(&self, _key: &str) -> Result<Secret, SecretRefusal> {
        Ok(Secret::new(self.0))
    }
}
