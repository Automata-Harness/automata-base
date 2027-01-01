//! The live transport, driven against a listener on this machine.
//!
//! The characteristic failure this file exists to rule out is a transport
//! tested against a mock client: a test that proves the adapter calls
//! *something*, not that `replen-net`'s boundary sits between the request and the
//! socket. So every request here goes through a real `replen_base::replen_net::Client`, the real
//! `reqwest` transport and a real TCP connection to a listener bound on
//! `127.0.0.1`. Nothing resolves a name, nothing leaves the machine, and the
//! offline gate stays offline.
//!
//! What the listener proves, one property at a time:
//!
//! - the encoder's bytes are the bytes on the wire, on the path its protocol
//!   names, for every kind the catalogue can name;
//! - one transport serves all of them - there is no per-kind arm to test;
//! - the endpoint policy is the entry's `base_url`: another host, port or path
//!   is refused before a name is resolved;
//! - a private address is refused by the client's typed error, naming the host,
//!   and that refusal is terminal rather than retried;
//! - the clamp `Capability::bound_max_output` applied is on the wire *and*
//!   reported on the stream, for all three encoders.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};

use replen_base::replen_errors::ErrorCode;
use replen_base::replen_net::{IpClass, NetError};
use replen_base::replen_provider::{
    AdapterKind, Bounded, Capability, CapabilityTable, CompatibleProvider, CompletionRequest,
    Error, Event, HttpRequest, NetTransport, NetworkMode, Protocol, Provider, Routed, admit,
};
use replen_base::replen_testkit::TempDir;

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The model every request names.
const MODEL: &str = "model";

/// A chat-completions answer: one text fragment, a stop, the sentinel.
const CHAT: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"chat answer\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

/// A responses answer: a completed event carries the text and the usage.
const RESPONSES: &str = concat!(
    "event: response.created\ndata: {\"response\":{\"id\":\"resp_1\",",
    "\"status\":\"in_progress\"}}\n\n",
    "event: response.output_text.delta\ndata: {\"output_index\":0,",
    "\"item_id\":\"msg_1\",\"delta\":\"responses answer\"}\n\n",
    "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",",
    "\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n\n",
);

/// A messages answer: start, one text block, `end_turn`, stop.
const MESSAGES: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,",
    "\"output_tokens\":1}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
    "{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
    "{\"type\":\"text_delta\",\"text\":\"messages answer\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
    "\"usage\":{\"output_tokens\":5}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

/// One request the listener read.
#[derive(Clone, Debug)]
struct Received {
    /// The request line and headers, as text.
    head: String,
    /// The body, exactly as it arrived.
    body: Vec<u8>,
}

impl Received {
    /// The path the request asked for, from the request line.
    fn path(&self) -> &str {
        self.head
            .split_whitespace()
            .nth(1)
            .unwrap_or("<no request line>")
    }

    /// The body as JSON, for a test that reads a field.
    fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Read one request head, up to the blank line that ends it.
fn read_head(socket: &mut TcpStream) -> std::io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while socket.read(&mut byte)? == 1 {
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The `content-length` a head declares, if it declares one.
fn content_length(head: &str) -> usize {
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            return value.trim().parse().unwrap_or(0);
        }
    }
    0
}

/// What a listener hands back: its port, the requests it read, and its thread.
type Listener = (
    u16,
    Arc<Mutex<Vec<Received>>>,
    std::thread::JoinHandle<std::io::Result<()>>,
);

/// A listener on loopback that answers one request with `answer`.
///
/// Returns its port, the requests it read, and the thread that served it, so a
/// test can assert both what arrived and that the hop was made at all.
fn serve_once(answer: &'static str) -> std::io::Result<Listener> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept()?;
        let head = read_head(&mut socket)?;
        let length = content_length(&head);
        let mut body = vec![0_u8; length];
        socket.read_exact(&mut body)?;
        if let Ok(mut seen) = recorded.lock() {
            seen.push(Received { head, body });
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });
    Ok((port, seen, handle))
}

/// A port nothing is listening on, obtained by binding and releasing one.
fn a_free_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

/// The requests the listener read, after its thread was joined.
fn requests(seen: &Arc<Mutex<Vec<Received>>>) -> Vec<Received> {
    seen.lock().map_or_default(|seen| seen.clone())
}

/// A transport for a loopback base URL, admitting loopback addresses.
fn loopback_transport(base_url: &str, dir: &TempDir) -> Result<NetTransport, NetError> {
    Ok(NetTransport::new(base_url, NetworkMode::On, dir.path())?.with_loopback())
}

/// The table an adapter over an unproven model is built with.
fn table() -> CapabilityTable {
    CapabilityTable::new().with(MODEL, Capability::unproven())
}

#[test]
fn every_kind_goes_through_the_one_transport() -> Fallible {
    let cases = [
        (
            AdapterKind::Openai,
            CHAT,
            "/v1/chat/completions",
            "chat answer",
        ),
        (
            AdapterKind::Local,
            CHAT,
            "/v1/chat/completions",
            "chat answer",
        ),
        (
            AdapterKind::Anthropic,
            MESSAGES,
            "/v1/messages",
            "messages answer",
        ),
    ];
    for (kind, answer, path, text) in cases {
        let dir = TempDir::new("provider-net-kind")?;
        let (port, seen, server) = serve_once(answer)?;
        let base = format!("http://127.0.0.1:{port}/v1");
        let admitted = admit("probe", Some(kind), &[String::from("probe")])?;
        let provider = Routed::new(
            &admitted,
            loopback_transport(&base, &dir)?,
            base.as_str(),
            MODEL,
        );
        let completion = provider.complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, text, "{kind:?}");
        server
            .join()
            .map_err(|_| "the listener thread panicked")??;

        let read = requests(&seen);
        let request = read.first().ok_or("the listener saw no request")?;
        assert_eq!(request.path(), path, "{kind:?}: {}", request.head);
        assert!(
            request.head.starts_with("POST "),
            "the live transport is POST-only: {}",
            request.head
        );
        assert!(
            request
                .head
                .to_ascii_lowercase()
                .contains("content-type: application/json"),
            "the body is JSON and the request says so: {}",
            request.head
        );
        assert!(
            request
                .head
                .to_ascii_lowercase()
                .contains(&format!("host: 127.0.0.1:{port}")),
            "the request reached this machine's listener: {}",
            request.head
        );
        // The adapter's bytes are the bytes on the wire. The body is the
        // encoder's, not a re-serialisation by the transport.
        let body = request.json().ok_or("the body was not JSON")?;
        assert_eq!(
            body.get("model").and_then(serde_json::Value::as_str),
            Some(MODEL),
            "{kind:?}"
        );
        assert!(
            body.get("stream").and_then(serde_json::Value::as_bool) == Some(true),
            "every protocol here streams: {body}"
        );
        // `replen-net` wrote the answer to an artifact and this transport read it
        // back: the completion above is proof, and the file is the receipt.
        let artifact = dir.join("body-0.bin");
        assert!(
            artifact.exists(),
            "the response body must be an artifact under {}",
            dir.path().display()
        );
        assert_eq!(std::fs::read(&artifact)?.len(), answer.len());
    }
    Ok(())
}

#[test]
fn the_live_transport_yields_a_delta_before_the_response_finishes() -> Fallible {
    let dir = TempDir::new("provider-net-live-stream")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        let head = read_head(&mut socket)?;
        let length = content_length(&head);
        let mut body = vec![0_u8; length];
        socket.read_exact(&mut body)?;
        let first = "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n";
        let second = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let total = first.len() + second.len();
        socket.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                 content-length: {total}\r\nconnection: close\r\n\r\n"
            )
            .as_bytes(),
        )?;
        socket.write_all(first.as_bytes())?;
        socket.flush()?;
        let _ = release_rx.recv();
        socket.write_all(second.as_bytes())?;
        socket.flush()?;
        Ok(())
    });
    let base = format!("http://127.0.0.1:{port}/v1");
    let admitted = admit("probe", Some(AdapterKind::Local), &[String::from("probe")])?;
    let provider = Routed::new(
        &admitted,
        loopback_transport(&base, &dir)?,
        base.as_str(),
        MODEL,
    );
    let mut stream = provider.stream(&CompletionRequest::new(MODEL))?;
    let first = stream
        .next()
        .ok_or("the stream ended before its first frame")??;
    match first {
        Event::Text { fragment } => assert_eq!(fragment, "first"),
        other => return Err(format!("expected the first text delta, got {other:?}").into()),
    }
    release_tx
        .send(())
        .map_err(|_| "the listener stopped before receiving the release")?;
    let completion = stream.complete()?;
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    assert_eq!(completion.text, "firstsecond");
    Ok(())
}

#[test]
fn the_transport_admits_plaintext_only_when_the_entry_names_it() -> Fallible {
    // A plaintext endpoint is a `Policy::allow_http` decision derived from the
    // base URL, not a global switch: an https entry never sends plaintext. The
    // policy refuses the scheme before a name is resolved, so this test needs
    // no listener at all.
    let dir = TempDir::new("provider-net-scheme")?;
    let transport = NetTransport::new("https://127.0.0.1:9/v1", NetworkMode::On, dir.path())?;
    let request = HttpRequest::post(
        "http://127.0.0.1:9/v1/chat/completions",
        Vec::new(),
        b"{}".to_vec(),
    );
    let refused = transport.exchange(&request).err().ok_or("an http target")?;
    assert!(
        matches!(refused, NetError::SchemeDenied { .. }),
        "an https entry must not send plaintext: {refused}"
    );
    Ok(())
}

#[test]
fn the_transport_policy_refuses_another_host_port_or_path() -> Fallible {
    let dir = TempDir::new("provider-net-policy")?;
    let (port, seen, server) = serve_once(CHAT)?;
    let base = format!("http://127.0.0.1:{port}/v1");
    let transport = loopback_transport(&base, &dir)?;

    let elsewhere_port = a_free_port()?;
    let another_port = HttpRequest::post(
        format!("http://127.0.0.1:{elsewhere_port}/v1/chat/completions"),
        Vec::new(),
        b"{}".to_vec(),
    );
    let refused = transport
        .exchange(&another_port)
        .err()
        .ok_or("a different port")?;
    assert!(
        matches!(refused, NetError::PortDenied { .. }),
        "the entry's port is the only one: {refused}"
    );

    let outside = HttpRequest::post(
        format!("http://127.0.0.1:{port}/elsewhere"),
        Vec::new(),
        b"{}".to_vec(),
    );
    let refused = transport
        .exchange(&outside)
        .err()
        .ok_or("a different path")?;
    assert!(
        matches!(refused, NetError::PathDenied { .. }),
        "the base URL's path is the only prefix: {refused}"
    );

    let another_host = HttpRequest::post(
        format!("http://127.0.0.2:{port}/v1/chat/completions"),
        Vec::new(),
        b"{}".to_vec(),
    );
    let refused = transport
        .exchange(&another_host)
        .err()
        .ok_or("a different host")?;
    assert!(
        matches!(refused, NetError::HostDenied { .. }),
        "the entry's host is the only one: {refused}"
    );

    // The endpoint itself is admitted, so the refusals above are a policy
    // rather than a transport that never works.
    let admitted = HttpRequest::post(
        format!("http://127.0.0.1:{port}/v1/chat/completions"),
        vec![(
            String::from("content-type"),
            String::from("application/json"),
        )],
        b"{}".to_vec(),
    );
    let response = transport.exchange(&admitted)?;
    assert_eq!(response.status(), 200);
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    assert_eq!(requests(&seen).len(), 1, "exactly one hop reached the wire");
    Ok(())
}

#[test]
fn the_transport_refuses_a_private_address_by_name() -> Fallible {
    let dir = TempDir::new("provider-net-private")?;
    // An address literal, so nothing is resolved and nothing is dialled: if the
    // client did not check the answer, the failure would be a connection error
    // rather than this refusal.
    let base = "http://10.0.0.42:8080/v1";
    let provider = CompatibleProvider::new(
        NetTransport::new(base, NetworkMode::On, dir.path())?,
        base,
        table(),
    );
    let error = provider
        .stream(&CompletionRequest::new(MODEL))
        .err()
        .ok_or("a private address")?;
    let Error::Net(refused) = &error else {
        return Err(format!("the client's refusal was not kept typed: {error:?}").into());
    };
    match refused {
        NetError::AddressDenied {
            host,
            address,
            class,
        } => {
            assert_eq!(host, "10.0.0.42", "the refusal names the host");
            assert_eq!(address.to_string(), "10.0.0.42");
            assert_eq!(*class, IpClass::Private);
        }
        other => return Err(format!("expected AddressDenied, got {other}").into()),
    }
    assert!(
        error.to_string().contains("10.0.0.42"),
        "the sentence names the host: {error}"
    );
    assert_eq!(error.code(), ErrorCode::NetBlocked);
    assert!(
        !error.retryable(),
        "a policy refusal cannot succeed on a second attempt"
    );
    Ok(())
}

/// A listener that answers `200` only to a request carrying `header`, and
/// `401` otherwise.
///
/// The header is compared lowercased, because HTTP header names are
/// case-insensitive and the listener is asserting the value, not the casing.
fn serve_requiring(header: &str, answer: &'static str) -> std::io::Result<Listener> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let expected = header.to_ascii_lowercase();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept()?;
        let head = read_head(&mut socket)?;
        let length = content_length(&head);
        let mut body = vec![0_u8; length];
        socket.read_exact(&mut body)?;
        let admitted = head.to_ascii_lowercase().contains(&expected);
        if let Ok(mut seen) = recorded.lock() {
            seen.push(Received { head, body });
        }
        let (status, text) = if admitted {
            ("200 OK", answer)
        } else {
            (
                "401 Unauthorized",
                "{\"error\":{\"message\":\"a credential is required\"}}",
            )
        };
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });
    Ok((port, seen, handle))
}

/// The one credential every auth test sends. A value with an ordinary shape:
/// no pattern filter catches it, so only a registration can.
const AUTH_KEY: &str = "canary-auth-5f2c9d";

#[test]
fn without_an_auth_credential_the_listener_answers_401_and_the_adapter_refuses() -> Fallible {
    // The control: the same listener and the same bytes, with no credential
    // registered. It proves the 200 above came from the header rather than
    // from a listener that admits everything.
    let dir = TempDir::new("provider-net-auth-control")?;
    let expected = format!("authorization: Bearer {AUTH_KEY}");
    let (port, seen, server) = serve_requiring(&expected, CHAT)?;
    let base = format!("http://127.0.0.1:{port}/v1");
    let provider = CompatibleProvider::new(loopback_transport(&base, &dir)?, &base, table());
    let error = provider
        .stream(&CompletionRequest::new(MODEL))
        .err()
        .ok_or("a listener that requires a credential must refuse the request")?;
    assert!(
        matches!(error, Error::Refused { status: 401, .. }),
        "the provider's 401 is a typed refusal, not a transport error: {error:?}"
    );
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    let read = requests(&seen);
    let request = read.first().ok_or("the listener saw no request")?;
    assert!(
        !request.head.to_ascii_lowercase().contains("authorization:"),
        "nothing sent a credential: {}",
        request.head
    );
    Ok(())
}

#[test]
fn the_off_mode_opens_no_socket_before_a_request() -> Fallible {
    // `NetworkMode::Off` is "no request at all", not "no host is allowed":
    // the transport refuses before the client has a transport to dial with.
    // The listener is non-blocking so the assertion is made without a sleep.
    let dir = TempDir::new("provider-net-auth-off")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let base = format!("http://127.0.0.1:{port}/v1");
    let transport = NetTransport::new(&base, NetworkMode::Off, dir.path())?.with_loopback();
    let request = HttpRequest::post(
        format!("{base}/chat/completions"),
        Vec::new(),
        b"{}".to_vec(),
    );
    let refused = transport
        .exchange(&request)
        .err()
        .ok_or("off mode must refuse the request")?;
    assert!(
        matches!(refused, NetError::NetworkOff),
        "the mode's own refusal, not a policy refusal: {refused}"
    );
    match listener.accept() {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        other => return Err(format!("off mode opened a socket: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn the_transport_reports_the_clamp_on_the_wire_and_the_stream() -> Fallible {
    // ADR-0011 decision 3: the adapter puts the bounded value on the wire *and*
    // reports that it did. The 4096 floor is `Capability::unproven`'s - the
    // record an unmeasured provider is admitted with - so a request for 200_000
    // is the case the decision was written for. All three encoders answer the
    // same way, through the same transport.
    let cases = [
        (Protocol::ChatCompletions, CHAT, "max_tokens"),
        (Protocol::Responses, RESPONSES, "max_output_tokens"),
        (Protocol::Messages, MESSAGES, "max_tokens"),
    ];
    for (protocol, answer, field) in cases {
        let dir = TempDir::new("provider-net-clamp")?;
        let (port, seen, server) = serve_once(answer)?;
        let base = format!("http://127.0.0.1:{port}/v1");
        let provider = CompatibleProvider::new(loopback_transport(&base, &dir)?, &base, table())
            .with_protocol(protocol);
        let mut stream =
            provider.stream(&CompletionRequest::new(MODEL).with_max_output(200_000))?;
        assert_eq!(
            stream.clamped(),
            Some(Bounded {
                value: 4_096,
                clamped: true,
            }),
            "{protocol}: the clamp must not be dropped on the way out"
        );
        stream.complete()?;
        server
            .join()
            .map_err(|_| "the listener thread panicked")??;
        let read = requests(&seen);
        let request = read.first().ok_or("the listener saw no request")?;
        let body = request.json().ok_or("the body was not JSON")?;
        assert_eq!(
            body.get(field).and_then(serde_json::Value::as_u64),
            Some(4_096),
            "{protocol}: the wire carries the number the stream reports: {body}"
        );
    }
    Ok(())
}

#[test]
fn the_transport_sends_get_to_models_under_the_endpoint_policy() -> Fallible {
    let dir = TempDir::new("provider-net-models-get")?;
    let (port, seen, server) = serve_once("{\"data\":[{\"id\":\"m\"}]}")?;
    let base = format!("http://127.0.0.1:{port}/v1");
    let transport = loopback_transport(&base, &dir)?;
    let request = HttpRequest::get(format!("http://127.0.0.1:{port}/v1/models"), Vec::new());
    let response = transport.exchange(&request)?;
    assert_eq!(response.status(), 200);
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    let read = requests(&seen);
    let request = read.first().ok_or("the listener saw no request")?;
    assert!(
        request.head.starts_with("GET /v1/models "),
        "{}",
        request.head
    );
    assert!(request.body.is_empty(), "a GET carries no body");
    // A path outside the base URL's prefix is still refused.
    let outside = HttpRequest::get(format!("http://127.0.0.1:{port}/elsewhere"), Vec::new());
    let refused = transport
        .exchange(&outside)
        .err()
        .ok_or("a different path")?;
    assert!(
        matches!(refused, NetError::PathDenied { .. }),
        "the base URL's path is the only prefix: {refused}"
    );
    Ok(())
}
