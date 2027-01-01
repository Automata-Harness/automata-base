//! The transport matrix: one conversation, two transports, and the guards that
//! make a stdio child and an HTTP exchange safe.
//!
//! 1. the same `initialize` / `tools/list` / `tools/call` conversation over stdio
//!    and over streamable HTTP produces the same answer, because it is one client
//!    over one trait;
//! 2. a stdio child's argv is the launcher, the `--`-terminated profile, the
//!    program and its arguments - never the program on its own;
//! 3. a stdio child's environment is exactly the allowlist, so no host secret is
//!    inherited;
//! 4. streamable HTTP carries the session id the server assigned, announces the
//!    protocol version, and reads an SSE reply;
//! 5. a declared credential is resolved through the broker, refused when it
//!    cannot be, refused over cleartext to a non-loopback host, and never printed.
//!
//! Every fixture is under `/tmp/opencode` and removed when the test ends.

#[path = "support/exchange.rs"]
mod exchange;
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/gate.rs"]
mod gate;
#[path = "support/recording.rs"]
mod recording;

use std::fs;

use exchange::{FakeExchange, StaticBroker, method_of, reply_with};
use fixture::Fixture;
use gate::RecorderGate;
use replen_base::replen_errors::ErrorCode;
use replen_base::replen_mcp::{
    Basis, Client, Credential, EnvAllowlist, HttpTransport, Id, Message, NoSecrets,
    PROTOCOL_VERSION, StdioTransport, Transport, Verdict,
};
use serde_json::{Value, json};

/// A two-tool catalogue: one read-only, one destructive by silence.
fn tools() -> Value {
    json!([
        {
            "name": "echo",
            "description": "Echo the text back.",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "write_note",
            "description": "Write a note into the vault.",
            "inputSchema": {"type": "object"},
        },
    ])
}

/// The conversation both transports must answer identically.
fn conversation(mut client: Client) -> Result<(String, usize, Value), Box<dyn std::error::Error>> {
    let info = client.initialize()?;
    let discovered = client.discover()?;
    let answer = client.call("echo", &json!({"text": "hi"}))?;
    client.idle_shutdown()?;
    Ok((info.name().to_owned(), discovered, answer))
}

/// The HTTP stand-in: it answers the four methods the conversation uses.
fn http_respond(
    request: &replen_base::replen_mcp::ExchangeRequest,
) -> Result<replen_base::replen_mcp::ExchangeResponse, replen_base::replen_mcp::ExchangeError> {
    let method = method_of(request)?;
    let result = match method.as_str() {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "stand-in", "version": "0.1.0"},
        }),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => json!({
            "content": [{"type": "text", "text": "ok"}],
            "isError": false,
        }),
        _other => json!({}),
    };
    let mut response = reply_with(request, &result)?;
    if method == "initialize" {
        response = replen_base::replen_mcp::ExchangeResponse::new(
            200,
            vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("mcp-session-id".to_owned(), "sess-1".to_owned()),
            ],
            response.body().to_owned(),
        );
    }
    Ok(response)
}

#[test]
fn transport_matrix_one_conversation_over_stdio_and_http_answers_the_same()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("matrix-same")?;
    let launcher = fixture::launcher(&fixture)?;
    let python = fixture::python()?;
    let server = fixture::stand_in_server(&fixture, &tools())?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()]);
    let stdio = Box::new(StdioTransport::spawn(&spec)?);
    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let over_stdio = conversation(Client::new("stand-in", stdio, gate))?;

    let (exchange, _seen) = FakeExchange::pair(http_respond);
    let http = Box::new(HttpTransport::new(
        "stand-in",
        "https://notes.example/mcp",
        exchange,
    )?);
    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let over_http = conversation(Client::new("stand-in", http, gate))?;

    assert_eq!(over_stdio.0, "stand-in");
    assert_eq!(over_stdio.1, 2);
    assert_eq!(over_stdio, over_http);
    Ok(())
}

#[test]
fn transport_matrix_stdio_child_argv_is_launcher_profile_program()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("matrix-argv")?;
    let launcher = recording::recording_launcher(&fixture)?;
    let python = fixture::python()?;
    let server = fixture::stand_in_server(&fixture, &tools())?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.clone().into_os_string()]);
    let mut transport = StdioTransport::spawn(&spec)?;
    transport.send(&Message::request(Id::Number(1), "ping", json!({})))?;
    let _reply = transport.next()?;
    transport.close()?;

    let argv = fs::read_to_string(fixture.join("child-argv"))?;
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(argv.first().copied(), launcher.path().to_str());
    assert_eq!(
        argv[1..7].to_vec(),
        vec![
            "--cwd",
            fixture.path().to_str().unwrap_or_default(),
            "--net",
            "off",
            "--",
            python.to_str().unwrap_or_default(),
        ]
    );
    assert_eq!(argv.get(7).copied(), server.to_str());
    Ok(())
}

#[test]
fn transport_matrix_stdio_child_sees_only_the_declared_environment()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("matrix-env")?;
    let launcher = recording::recording_launcher(&fixture)?;
    let python = fixture::python()?;
    let server = fixture::stand_in_server(&fixture, &tools())?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()])
        .with_env(EnvAllowlist::from_names(&["PATH"])?);
    let mut transport = StdioTransport::spawn(&spec)?;
    transport.send(&Message::request(Id::Number(1), "ping", json!({})))?;
    let _reply = transport.next()?;
    transport.close()?;

    let env = fs::read_to_string(fixture.join("child-env"))?;
    let names: Vec<&str> = env
        .lines()
        .map(|line| line.split_once('=').map_or(line, |(name, _value)| name))
        .collect();
    // `PWD`, `SHLVL` and `_` are the launcher shell's own; `PATH` is the one
    // variable the spec declared, and `HOME` is one the parent holds and the
    // spec did not, so its absence is the allowlist holding.
    assert!(names.contains(&"PATH"), "{names:?}");
    assert!(!names.contains(&"HOME"), "{names:?}");
    assert!(!env.contains("HOME="));

    // And with nothing declared, not even the parent's PATH arrives.
    let empty = Fixture::new("matrix-env-none")?;
    let launcher = recording::recording_launcher(&empty)?;
    let server = fixture::stand_in_server(&empty, &tools())?;
    let spec = fixture::spec(&empty, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()]);
    let mut transport = StdioTransport::spawn(&spec)?;
    transport.send(&Message::request(Id::Number(1), "ping", json!({})))?;
    let _reply = transport.next()?;
    transport.close()?;
    let env = fs::read_to_string(empty.join("child-env"))?;
    assert!(!env.contains("PATH="), "{env}");
    Ok(())
}

#[test]
fn transport_matrix_http_carries_the_session_id_and_the_protocol_header()
-> Result<(), Box<dyn std::error::Error>> {
    let (exchange, seen) = FakeExchange::pair(http_respond);
    let mut transport = HttpTransport::new("stand-in", "https://notes.example/mcp", exchange)?;
    // The transport is driven directly, so the assertions are about the wire and
    // not about the client's state.
    transport.send(&Message::request(Id::Number(1), "initialize", json!({})))?;
    let _first = transport.next()?;
    transport.send(&Message::request(Id::Number(2), "tools/list", json!({})))?;
    let _second = transport.next()?;

    let requests = exchange::seen(&seen)?;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].header("mcp-protocol-version"),
        Some(PROTOCOL_VERSION)
    );
    assert_eq!(requests[0].header("mcp-session-id"), None);
    assert_eq!(requests[1].header("mcp-session-id"), Some("sess-1"));
    assert_eq!(transport.session(), Some("sess-1"));
    Ok(())
}

#[test]
fn transport_matrix_http_reads_an_sse_reply_and_skips_the_notification()
-> Result<(), Box<dyn std::error::Error>> {
    let body = concat!(
        "event: message\n",
        "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n",
        "\n",
        "event: message\n",
        "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n",
        "\n",
    );
    let (exchange, _seen) = FakeExchange::pair(move |_request| {
        Ok(replen_base::replen_mcp::ExchangeResponse::new(
            200,
            vec![("content-type".to_owned(), "text/event-stream".to_owned())],
            body,
        ))
    });
    let transport = HttpTransport::new("stand-in", "https://notes.example/mcp", exchange)?;
    let mut client = Client::new(
        "stand-in",
        Box::new(transport),
        RecorderGate::pair(Verdict::allow(Basis::Rule)).0,
    );
    client.ping()?;
    assert!(client.tools_changed());
    Ok(())
}

#[test]
fn transport_matrix_http_refuses_a_credential_the_broker_cannot_resolve()
-> Result<(), Box<dyn std::error::Error>> {
    let (exchange, seen) = FakeExchange::pair(http_respond);
    let mut transport = HttpTransport::new("notes", "https://notes.example/mcp", exchange)?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(Box::new(NoSecrets));
    let error = transport
        .send(&Message::request(Id::Number(1), "ping", json!({})))
        .err()
        .ok_or("a missing credential was sent anyway")?;
    assert!(matches!(
        error,
        replen_base::replen_mcp::McpError::SecretMissing { ref key, .. } if key == "mcp.notes"
    ));
    assert_eq!(error.code(), ErrorCode::SecretMissing);
    assert!(
        exchange::seen(&seen)?.is_empty(),
        "no request may leave without its credential"
    );
    Ok(())
}

#[test]
fn transport_matrix_http_refuses_a_credential_over_cleartext()
-> Result<(), Box<dyn std::error::Error>> {
    let (exchange, seen) = FakeExchange::pair(http_respond);
    let mut transport = HttpTransport::new("notes", "http://notes.example/mcp", exchange)?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(StaticBroker::holding("token-value"));
    let error = transport
        .send(&Message::request(Id::Number(1), "ping", json!({})))
        .err()
        .ok_or("a token was sent over cleartext")?;
    assert!(error.to_string().contains("cleartext"), "{error}");
    assert!(exchange::seen(&seen)?.is_empty());

    // `0.0.0.0` is the wildcard address and is not loopback: a credential must
    // not be released on a routing decision.
    let (exchange, seen) = FakeExchange::pair(http_respond);
    let mut wildcard = HttpTransport::new("notes", "http://0.0.0.0:8765/mcp", exchange)?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(StaticBroker::holding("token-value"));
    let error = wildcard
        .send(&Message::request(Id::Number(1), "ping", json!({})))
        .err()
        .ok_or("a token was sent over cleartext to the wildcard address")?;
    assert!(error.to_string().contains("cleartext"), "{error}");
    assert!(exchange::seen(&seen)?.is_empty());

    // Loopback is the exception: a local server is not a proxy.
    let (exchange, seen) = FakeExchange::pair(|request| reply_with(request, &json!({})));
    let mut local = HttpTransport::new("notes", "http://127.0.0.1:8765/mcp", exchange)?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(StaticBroker::holding("token-value"));
    local.send(&Message::request(Id::Number(1), "ping", json!({})))?;
    let requests = exchange::seen(&seen)?;
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer token-value")
    );
    Ok(())
}

#[test]
fn transport_matrix_http_never_prints_the_credential() -> Result<(), Box<dyn std::error::Error>> {
    let (exchange, seen) = FakeExchange::pair(|request| reply_with(request, &json!({})));
    let mut transport = HttpTransport::new("notes", "https://notes.example/mcp", exchange)?
        .with_credential(Credential::new("mcp.notes"))
        .with_broker(StaticBroker::holding("token-value"));
    transport.send(&Message::request(Id::Number(1), "ping", json!({})))?;

    let requests = exchange::seen(&seen)?;
    let printed = format!("{:?}", requests[0]);
    assert!(printed.contains("<redacted>"), "{printed}");
    assert!(!printed.contains("token-value"), "{printed}");
    // The header *table* holds zeroizing values, not `String`s: a plain `String`
    // prints its contents, so this is what says the credential has no copy that
    // outlives its use. The `format!` that spells `Bearer` is moved into one of
    // these rather than left as a `String` beside it.
    let table = format!("{:?}", requests[0].headers());
    assert!(!table.contains("token-value"), "{table}");
    assert!(table.contains("<redacted>"), "{table}");
    // The configuration carries the key and never a value.
    let configured = serde_json::to_string(&Credential::new("mcp.notes"))?;
    assert_eq!(configured, r#"{"key":"mcp.notes"}"#);
    Ok(())
}
