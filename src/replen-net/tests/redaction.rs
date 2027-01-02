//! A secret reaches no log, no error, no redirect target and no artifact.
//!
//! Two layers are tested separately, because they cover different failures. The
//! *pattern* filter in `replen-secrets` catches the shapes it knows - a bearer
//! header, a `token=` parameter - and the *registered* value catches everything
//! else, including a transport's own message quoting the request it could not
//! send. A test that only used a `token=` value would pass with the registration
//! removed, so both are here.
//!
//! The artifact is the fourth surface. A response body is the payload, so it is
//! not masked: a body carrying a value **registered** with the call's filter is
//! refused, and the refusal leaves no file. A value the pattern heuristics merely
//! suspect is not enough - `Bearer authentication is required` is prose, and a
//! body no filter registered a value in is written byte for byte. The refusal is
//! checked on both shapes of arrival - a declared length and a stream with none -
//! and the over-cap path is checked for a registered value and for the beginning
//! of one, because the dropped chunk could complete it.

#[path = "support/redaction.rs"]
pub mod support;

use std::io::Read;
use std::sync::Arc;

use replen_base::replen_net::{AllowRule, NetError, Policy, Request};
use replen_base::replen_secrets::{Redactor, Secret};
use replen_base::replen_testkit::TempDir;

use support::{CapturingLog, Reply, ScriptedResolver, ScriptedTransport, sa, scripted_client};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A value with no recognizable shape: no `sk-`, no `Bearer`, no `token=`.
const CANARY: &str = "canary7f3a91b2";

/// A second value that is neither registered nor pattern-shaped.
///
/// Under `authorization`, only the sensitive-name branch can keep it out of a
/// line. A `Bearer` value would be redacted by the pattern filter even if that
/// branch were gone, so the assertion would pass on the old behavior.
const BARE: &str = "canary-bare-0f1e2d3c";

/// A password with no pattern shape and no registration.
///
/// Only removing the userinfo from a malformed target keeps it out of the
/// refusal; no filter in the client knows the value.
const PASSWORD: &str = "canary-password-123";

fn policy() -> Policy {
    match (
        AllowRule::host("docs.example.com"),
        AllowRule::host("mirror.example.com"),
    ) {
        (Ok(one), Ok(two)) => Policy::deny_all().allow(one).allow(two),
        _ => Policy::deny_all(),
    }
}

fn resolver() -> ScriptedResolver {
    ScriptedResolver::new()
        .answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)])
        .answer("mirror.example.com", vec![sa(93, 184, 216, 35, 443)])
}

#[test]
fn a_credential_header_and_a_token_parameter_never_reach_a_log() -> Fallible {
    let dir = TempDir::new("net-redact-log")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::ok("body")));
    let log = Arc::new(CapturingLog::new());
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::clone(&log),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));
    let url = format!("https://docs.example.com/guide?access_token={CANARY}");
    let answer = client.send(
        &Request::get(&url)
            // BARE has no pattern and is not registered, so only the
            // sensitive-name branch can hide it: the value assertion reddens
            // if that branch is removed.
            .header("authorization", BARE)
            .header("cookie", &format!("session={CANARY}"))
            .header("accept", "application/json"),
    );
    assert!(answer.is_ok(), "{answer:?}");
    let logged = log.joined();
    assert!(!logged.is_empty(), "a request line is recorded");
    assert!(
        !logged.contains(CANARY),
        "the credential must not reach the log: {logged}"
    );
    assert!(
        !logged.contains(BARE),
        "a bare authorization value is hidden by its name, not by a pattern: {logged}"
    );
    assert!(
        logged.contains("[REDACTED]"),
        "the log says a value was redacted: {logged}"
    );
    assert!(
        logged.contains("authorization=[REDACTED]"),
        "the header is named and its value is not: {logged}"
    );
    assert!(
        logged.contains("application/json"),
        "an ordinary header is still readable: {logged}"
    );
    Ok(())
}

#[test]
fn a_refused_request_header_is_counted_and_logged_without_its_text() -> Fallible {
    let dir = TempDir::new("net-redact-refused-header")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::ok("body")));
    let log = Arc::new(CapturingLog::new());
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        Arc::clone(&log),
        dir.path(),
    )?;
    let request = Request::get("https://docs.example.com/x")
        .header("x-evil\nforged: yes", "value")
        .header("accept", "application/json");
    assert_eq!(
        request.refused_headers(),
        1,
        "an invalid header is counted, not lost silently"
    );
    let answer = client.send(&request);
    assert!(answer.is_ok(), "{answer:?}");
    let logged = log.joined();
    assert!(
        logged.contains("dropped 1 caller request header(s) that were not valid fields"),
        "the client says how many headers it dropped: {logged}"
    );
    assert!(
        !logged.contains("forged"),
        "the log does not quote the invalid name: {logged}"
    );
    let seen = transport.seen();
    assert!(
        seen[0].headers.contains("accept"),
        "the valid header still reaches the wire"
    );
    Ok(())
}

#[test]
fn a_redirect_target_carrying_a_secret_is_redacted_in_the_refusal() -> Fallible {
    let dir = TempDir::new("net-redact-redirect")?;
    // The redirect is to an allowlisted host but outside the allowed path
    // prefix, so the refusal quotes the path - which is where the token is.
    let rule = match AllowRule::host("docs.example.com") {
        Ok(rule) => rule.path_prefix("/v1/"),
        Err(_) => return Err("the test's own pattern is invalid".into()),
    };
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::redirect(
        302,
        &format!("https://docs.example.com/v2/?token={CANARY}"),
    )));
    let log = Arc::new(CapturingLog::new());
    let client = scripted_client(
        Policy::deny_all().allow(rule),
        Arc::new(resolver()),
        transport,
        log,
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));
    let refused = client
        .send(&Request::get("https://docs.example.com/v1/start"))
        .err();
    let rendered = refused
        .as_ref()
        .map_or_else(String::new, ToString::to_string);
    assert!(
        matches!(refused.as_ref(), Some(NetError::PathDenied { .. })),
        "the refusal is about the path, which is where the token was: {refused:?}"
    );
    assert!(
        !rendered.contains(CANARY),
        "a redirect target is not echoed with its credential: {rendered}"
    );
    Ok(())
}

#[test]
fn a_malformed_redirect_location_carries_no_query_token() -> Fallible {
    let dir = TempDir::new("net-malformed-redirect")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::redirect(
        302,
        &format!("https://docs.example.com:bad/next?q={CANARY}"),
    )));
    let log = Arc::new(CapturingLog::new());
    // No registration: the query is removed from the target, not merely
    // filtered by a value this client was told about.
    let client = scripted_client(policy(), Arc::new(resolver()), transport, log, dir.path())?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err()
        .ok_or("a malformed redirect Location was followed")?;
    match &refused {
        NetError::Malformed { target, .. } => {
            assert_eq!(
                target, "https://docs.example.com:bad/next",
                "the server-controlled query is not part of the refusal"
            );
            assert!(!target.contains(CANARY), "{target}");
        }
        other => {
            return Err(format!("expected a malformed refusal, got {other:?}").into());
        }
    }
    let rendered = refused.to_string();
    assert!(
        !rendered.contains(CANARY),
        "the refusal carries no query token: {rendered}"
    );
    Ok(())
}

#[test]
fn a_malformed_initial_url_carrying_userinfo_is_refused_without_echoing_it() -> Fallible {
    let dir = TempDir::new("net-redact-malformed-userinfo")?;
    let transport = Arc::new(ScriptedTransport::new());
    // No registration: the password is removed from the target structurally,
    // not filtered by a value this client was told about.
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let url = format!("https://user:{PASSWORD}@docs.example.com:bad/x");
    let refused = client
        .send(&Request::get(&url))
        .err()
        .ok_or("a malformed URL carrying userinfo was sent")?;
    match &refused {
        NetError::Malformed { target, .. } => {
            assert_eq!(
                target, "https://docs.example.com:bad/x",
                "the refusal keeps the host and drops the userinfo"
            );
            assert!(!target.contains(PASSWORD), "{target}");
        }
        other => {
            return Err(format!("expected a malformed refusal, got {other:?}").into());
        }
    }
    let rendered = refused.to_string();
    assert!(
        !rendered.contains(PASSWORD),
        "an unregistered password in the URL is not echoed: {rendered}"
    );
    assert_eq!(
        transport.calls(),
        0,
        "a parse refusal never reaches the transport"
    );
    Ok(())
}

#[test]
fn a_malformed_redirect_location_carrying_userinfo_is_refused_without_echoing_it() -> Fallible {
    let dir = TempDir::new("net-redact-malformed-redirect-userinfo")?;
    let location = format!("https://user:{PASSWORD}@docs.example.com:bad/next");
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::redirect(302, &location)));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err()
        .ok_or("a malformed redirect Location carrying userinfo was followed")?;
    match &refused {
        NetError::Malformed { target, .. } => {
            assert_eq!(target, "https://docs.example.com:bad/next");
            assert!(!target.contains(PASSWORD), "{target}");
        }
        other => {
            return Err(format!("expected a malformed refusal, got {other:?}").into());
        }
    }
    let rendered = refused.to_string();
    assert!(
        !rendered.contains(PASSWORD),
        "the server-controlled password is not echoed: {rendered}"
    );
    assert_eq!(
        transport.calls(),
        1,
        "the first hop was made and the redirect was not followed"
    );
    Ok(())
}

#[test]
fn a_registered_value_is_redacted_even_where_no_pattern_would_catch_it() -> Fallible {
    let dir = TempDir::new("net-redact-transport")?;
    // A transport message that quotes the request. Nothing in the text has the
    // shape of a credential, so only the registration can catch it.
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::Failure(NetError::Transport {
            host: "docs.example.com".to_owned(),
            message: format!("the connection was reset after sending {CANARY}"),
        })),
    );
    let log = Arc::new(CapturingLog::new());
    let client = scripted_client(policy(), Arc::new(resolver()), transport, log, dir.path())?
        .with_credential(&Secret::new(CANARY));
    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .map_or_default(|error| error.to_string());
    assert!(refused.contains("connection was reset"), "{refused}");
    assert!(
        !refused.contains(CANARY),
        "a registered value is redacted wherever it appears: {refused}"
    );
    Ok(())
}

#[test]
fn a_secret_in_a_url_with_userinfo_is_refused_without_echoing_it() -> Fallible {
    let dir = TempDir::new("net-redact-userinfo")?;
    let transport = Arc::new(ScriptedTransport::new());
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));
    let url = format!("https://user:{CANARY}@docs.example.com/x");
    let rendered = client
        .send(&Request::get(&url))
        .err()
        .map_or_default(|error| error.to_string());
    assert!(!rendered.is_empty(), "the request is refused");
    assert!(
        !rendered.contains(CANARY),
        "a password in the URL must not be echoed: {rendered}"
    );
    assert_eq!(transport.calls(), 0);
    Ok(())
}

#[test]
fn the_pattern_filter_alone_catches_a_bearer_header_in_an_error() {
    // No client and no registration: this is the path an error takes when it is
    // formatted somewhere that has neither, and it still must not print the
    // credential.
    let error = NetError::Malformed {
        target: format!("https://docs.example.com/x?access_token={CANARY}"),
        reason: "the host is empty".to_owned(),
    };
    let rendered = error.to_string();
    assert!(!rendered.contains(CANARY), "{rendered}");
}

/// The values a `{:?}` must not print, in the shapes a real credential has.
///
/// A `Debug` implementation is a log line away from a transcript, and a daemon
/// that writes `tracing::debug!("{request:?}")` is a daemon whose log is the
/// leak. Every type here used to derive it.
const BEARER: &str = "Bearer canary-0f1e2d3c";

#[test]
fn a_debug_rendering_of_headers_carries_no_credential_and_no_name() {
    let mut headers = replen_base::replen_net::Headers::new();
    assert!(headers.insert("authorization", BEARER));
    assert!(headers.insert("cookie", &format!("session={CANARY}")));
    // A header this crate has never heard of, whose value has the shape of a
    // credential: the pattern filter is what catches this one.
    assert!(headers.insert("x-trace", &format!("Bearer {CANARY}")));
    // A credential echoed as a name. R2.14 printed names, so this one reached
    // the transcript even after the values were masked; `Debug` now has no
    // redactor to clear it with, so it prints no name at all.
    assert!(headers.insert(&format!("x-{CANARY}"), "1"));
    assert!(headers.insert("accept", "application/json"));
    let rendered = format!("{headers:?}");
    for text in [
        CANARY,
        "canary-0f1e2d3c",
        "authorization",
        "application/json",
    ] {
        assert!(
            !rendered.contains(text),
            "a formatter with no redactor prints no header text: {rendered}"
        );
    }
    assert!(
        rendered.contains("len: 5"),
        "the rendering still says how many headers arrived: {rendered}"
    );
}

#[test]
fn a_debug_rendering_of_a_request_carries_no_credential() {
    let request = Request::get(&format!(
        "https://docs.example.com/guide?access_token={CANARY}"
    ))
    .header("authorization", BEARER)
    .header("cookie", &format!("session={CANARY}"))
    .body(format!("a body that quotes {CANARY}").into_bytes());
    let rendered = format!("{request:?}");
    assert!(!rendered.contains(CANARY), "{rendered}");
    assert!(!rendered.contains("canary-0f1e2d3c"), "{rendered}");
    assert!(rendered.contains("[REDACTED]"), "{rendered}");
}

#[test]
fn a_debug_rendering_of_a_response_carries_no_credential() -> Fallible {
    // The property is `Headers`', not `Response`'s: `Response` derives `Debug`
    // and its only credential-bearing field is the headers, whose own `Debug`
    // redacts. This test would pass with either impl, which is why the
    // hand-written one was dropped rather than kept as a second place to drift.
    let dir = TempDir::new("net-redact-debug-response")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![
            ("set-cookie".to_owned(), format!("session={CANARY}")),
            ("x-session".to_owned(), format!("Bearer {CANARY}")),
        ],
        body: b"body".to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let response = client.send(&Request::get("https://docs.example.com/x"))?;
    let rendered = format!("{response:?}");
    for text in [CANARY, "set-cookie", "x-session"] {
        assert!(
            !rendered.contains(text),
            "a formatter with no redactor prints no header text: {rendered}"
        );
    }
    assert!(
        rendered.contains("len: 2"),
        "the response says how many headers arrived: {rendered}"
    );
    Ok(())
}

#[test]
fn a_debug_rendering_of_a_wire_request_carries_no_credential() -> Fallible {
    let mut headers = replen_base::replen_net::Headers::new();
    assert!(headers.insert("authorization", BEARER));
    assert!(headers.insert("cookie", &format!("session={CANARY}")));
    let wire = replen_base::replen_net::WireRequest {
        method: replen_base::replen_net::Method::Get,
        target: replen_base::replen_net::Target::parse(&format!(
            "https://docs.example.com/guide?access_token={CANARY}"
        ))?,
        headers,
        body: Some(format!("a body that quotes {CANARY}").into_bytes()),
        addresses: vec![sa(93, 184, 216, 34, 443)],
        route: replen_base::replen_net::Route::Direct,
        timeout: std::time::Duration::from_secs(30),
    };
    let rendered = format!("{wire:?}");
    for text in [CANARY, "canary-0f1e2d3c", "authorization", "session="] {
        assert!(
            !rendered.contains(text),
            "the wire request prints neither header names nor values: {rendered}"
        );
    }
    assert!(
        rendered.contains("len: 2"),
        "it still says how many headers were sent: {rendered}"
    );
    Ok(())
}

#[test]
fn a_debug_rendering_of_a_refusal_carries_no_credential() {
    // The transport's own message quoting the request, which is the shape a
    // connection error takes when a library prints what it was sending.
    let error = NetError::Transport {
        host: "docs.example.com".to_owned(),
        message: format!("the connection was reset after sending {BEARER}"),
    };
    let rendered = format!("{error:?}");
    assert!(!rendered.contains("canary-0f1e2d3c"), "{rendered}");
    assert!(rendered.contains("Transport"), "{rendered}");
    assert!(
        rendered.contains("net.blocked") || rendered.contains("internal.unexpected"),
        "{rendered}"
    );

    let error = NetError::Malformed {
        target: format!("https://docs.example.com/x?access_token={CANARY}"),
        reason: "the host is empty".to_owned(),
    };
    let rendered = format!("{error:?}");
    assert!(!rendered.contains(CANARY), "{rendered}");
}

/// A registered credential returned as the body, with the length declared.
///
/// A body is the payload: masking it would corrupt the answer, so the writer
/// refuses and leaves no file. The refusal is typed, and its sentence carries
/// neither the canary nor the words around it.
#[test]
fn a_declared_length_body_carrying_a_registered_credential_is_refused() -> Fallible {
    let dir = TempDir::new("net-redact-body-declared")?;
    let body = format!("the server says: {CANARY}");
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));

    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .ok_or("a body carrying a registered credential was written")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "the refusal is the client's own body refusal: {refused:?}"
    );
    let rendered = refused.to_string();
    assert!(rendered.contains("docs.example.com"), "{rendered}");
    assert!(rendered.contains("credential"), "{rendered}");
    assert!(
        !rendered.contains(CANARY),
        "the refusal quotes the credential: {rendered}"
    );
    assert!(
        !rendered.contains("the server says"),
        "the refusal quotes the body around the credential: {rendered}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "a refused body leaves no artifact, not even an empty one"
    );
    Ok(())
}

/// The same property with no `content-length`, and the canary split across
/// reads.
///
/// Seven bytes a read means a read boundary falls inside the canary, so a check
/// that looked at one chunk at a time would let it through.
#[test]
fn a_streamed_body_carrying_a_registered_credential_is_refused() -> Fallible {
    let dir = TempDir::new("net-redact-body-streamed")?;
    let body = format!("{}{CANARY}{}", "x".repeat(40), "y".repeat(40));
    let chunk = 7;
    assert!(
        CANARY.len() > chunk,
        "the canary must be longer than one read, so a read boundary falls inside it"
    );
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Dribbled {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        chunk,
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));

    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .ok_or("a streamed body carrying a registered credential was written")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "the stream is checked like a length-declared body: {refused:?}"
    );
    let rendered = refused.to_string();
    assert!(!rendered.contains(CANARY), "{rendered}");
    assert!(
        !rendered.contains(&body),
        "the refusal quotes the stream: {rendered}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "a refused stream leaves no artifact"
    );
    Ok(())
}

#[test]
fn a_streaming_body_carrying_a_registered_credential_refuses_without_emitting_or_artifact()
-> Fallible {
    let dir = TempDir::new("net-redact-body-streaming-api")?;
    let body = format!("{}{CANARY}{}", "x".repeat(40), "y".repeat(40));
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Dribbled {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        chunk: 7,
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));
    let response = client.send_streaming(&Request::get("https://docs.example.com/x"))?;
    let mut reader = response.into_body();
    let mut emitted = Vec::new();
    let mut refused = None;
    let mut buffer = [0_u8; 16];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => emitted.extend_from_slice(&buffer[..count]),
            Err(error) => {
                refused = Some(error);
                break;
            }
        }
    }
    let error = refused.ok_or("the credential-bearing stream was accepted")?;
    let net = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<NetError>())
        .ok_or_else(|| format!("the stream error lost its typed refusal: {error}"))?;
    assert!(
        matches!(net, NetError::BodyCarriesCredential { .. }),
        "the stream error is the body refusal: {net:?}"
    );
    assert!(
        emitted.iter().all(|byte| *byte == b'x'),
        "bytes of the credential or its prefix were emitted before the refusal: {:?}",
        String::from_utf8_lossy(&emitted)
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "a refused streaming body leaves no artifact"
    );
    Ok(())
}

/// The control: the same bytes, no registration, written as they arrived.
///
/// Without this, the two refusals above would pass for a client that refuses
/// every body.
#[test]
fn a_body_with_no_credential_is_written_byte_for_byte() -> Fallible {
    let dir = TempDir::new("net-redact-body-control")?;
    let body = format!("the server says: {CANARY}");
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;

    let response = client.send(&Request::get("https://docs.example.com/x"))?;
    assert_eq!(response.body().len(), body.len() as u64);
    assert_eq!(
        std::fs::read(response.body().path())?,
        body.as_bytes(),
        "an ordinary body is the server's bytes, not a rewrite"
    );
    Ok(())
}

/// A body that is over the cap *and* carries a credential is refused as the
/// credential.
///
/// The cap keeps a partial file as evidence of what the server sent, but a body
/// whose kept bytes carry a credential may not leave that file behind: the
/// credential refusal wins, and nothing is written.
#[test]
fn a_body_that_is_over_the_cap_and_carries_a_credential_leaves_no_partial_file() -> Fallible {
    let dir = TempDir::new("net-redact-body-over-cap")?;
    let body = format!("{CANARY}{}", "x".repeat(200));
    let policy = support::https_for(&["docs.example.com"]).with_max_response_bytes(64);
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Dribbled {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        // The first read stays inside the cap, so the canary is in the bytes the
        // cap would otherwise keep.
        chunk: 40,
    }));
    let client = scripted_client(
        policy,
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));

    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .ok_or("an over-cap body carrying a credential was written")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "the credential refusal wins over the cap refusal: {refused:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "the partial file the cap would keep is not written when it would hold a credential"
    );
    Ok(())
}

/// A body that only matches a pattern, with nothing registered, is written.
///
/// The rule is registration, not shape. `Bearer authentication is required` is
/// prose, a documented `Authorization` header is an answer, and `replen-docs`
/// sends with a client that registers nothing at all: refusing these would turn
/// a page into a transport error. An unrelated registration in the call is not
/// enough to refuse it either.
#[test]
fn a_body_carrying_only_a_pattern_shaped_credential_is_written() -> Fallible {
    let dir = TempDir::new("net-redact-body-pattern")?;
    let body = "the header was: Bearer abcdefghijklmnop".to_owned();
    let unrelated = "canary-9f3c2a1b0d8e7f60";
    assert!(
        !body.contains(unrelated),
        "the body must not carry the registered value"
    );
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(unrelated));

    let response = client.send(&Request::get("https://docs.example.com/x"))?;
    assert_eq!(
        std::fs::read(response.body().path())?,
        body.as_bytes(),
        "a pattern-shaped body holds no registered value, so it is written byte for byte"
    );
    Ok(())
}

/// The control for the test above: the same shape, registered, is refused.
///
/// Only the registration changes - the body still matches the bearer pattern -
/// so the refusal is the registration and not the heuristic.
#[test]
fn a_registered_value_in_a_pattern_shaped_body_is_refused() -> Fallible {
    let dir = TempDir::new("net-redact-body-pattern-registered")?;
    let body = "the header was: Bearer abcdefghijklmnop".to_owned();
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new("abcdefghijklmnop"));

    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .ok_or("a registered value in a pattern-shaped body was written")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "{refused:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "the refusal leaves no artifact"
    );
    Ok(())
}

/// A registered value that straddles the cap leaves no partial file.
///
/// The kept prefix ends in the first bytes of the canary and the chunk that
/// trips the cap holds the rest. A writer that filtered only the kept bytes
/// would leave those first bytes on disk; the prefix is refused like the value.
#[test]
fn an_over_cap_body_whose_kept_bytes_end_in_a_registered_value_leaves_no_partial_file() -> Fallible
{
    let dir = TempDir::new("net-redact-body-straddle")?;
    let body = format!("{}{CANARY}{}", "x".repeat(60), "y".repeat(100));
    let kept = &body.as_bytes()[..64];
    assert!(
        !kept
            .windows(CANARY.len())
            .any(|run| run == CANARY.as_bytes()),
        "the kept prefix must not hold the whole canary, or this tests nothing"
    );
    assert!(
        kept.ends_with(&CANARY.as_bytes()[..4]),
        "the kept prefix ends inside the canary"
    );
    let policy = support::https_for(&["docs.example.com"]).with_max_response_bytes(64);
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Dribbled {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        chunk: 64,
    }));
    let client = scripted_client(
        policy,
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));

    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err()
        .ok_or("a partial registered value was written")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "a prefix the dropped chunk could complete is refused: {refused:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "no partial file is written when it ends in the beginning of a credential"
    );
    Ok(())
}

/// A body that ends with the beginning of a registered value is written at EOF.
///
/// There is no dropped chunk to complete it, so it holds no registered value;
/// the prefix rule belongs to the cap boundary and to nowhere else.
#[test]
fn a_body_ending_in_a_registered_prefix_is_written() -> Fallible {
    let dir = TempDir::new("net-redact-body-prefix-eof")?;
    let body = "the server says: canary-7d6e".to_owned();
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));

    let response = client.send(&Request::get("https://docs.example.com/x"))?;
    assert_eq!(
        std::fs::read(response.body().path())?,
        body.as_bytes(),
        "nothing will complete the prefix, so the body is not a credential"
    );
    Ok(())
}

/// A filter passed to `send_with` joins the client's own; it does not replace it.
///
/// The surface that passes a filter has registered nothing itself in this test,
/// so a writer that consulted only the passed filter would write the body.
#[test]
fn send_with_keeps_the_client_filter_on_the_writer() -> Fallible {
    let dir = TempDir::new("net-redact-body-both-filters")?;
    let body = format!("the server says: {CANARY}");
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: vec![("content-length".to_owned(), body.len().to_string())],
        body: body.as_bytes().to_vec(),
    }));
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?
    .with_credential(&Secret::new(CANARY));
    let surface = Redactor::new();
    assert!(
        surface.is_empty(),
        "the surface filter registers nothing here"
    );

    let refused = client
        .send_with(&Request::get("https://docs.example.com/x"), &surface)
        .err()
        .ok_or("the client filter was dropped by send_with")?;
    assert!(
        matches!(refused, NetError::BodyCarriesCredential { .. }),
        "{refused:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path())?.count(),
        0,
        "the refusal leaves no artifact"
    );
    Ok(())
}

/// A refusal from `send_with` is rendered through the filter that call was given.
///
/// Nothing is registered with the client here, so only the passed filter can
/// keep the canary out of the sentence.
#[test]
fn a_refusal_from_send_with_is_redacted_by_the_filter_it_was_given() -> Fallible {
    let dir = TempDir::new("net-redact-send-with-error")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::Failure(NetError::Transport {
            host: "docs.example.com".to_owned(),
            message: format!("the connection was reset after sending {CANARY}"),
        })),
    );
    let client = scripted_client(
        policy(),
        Arc::new(resolver()),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let mut surface = Redactor::new();
    assert!(surface.register(&Secret::new(CANARY)));

    let rendered = client
        .send_with(&Request::get("https://docs.example.com/x"), &surface)
        .err()
        .map_or_default(|error| error.to_string());
    assert!(rendered.contains("connection was reset"), "{rendered}");
    assert!(
        !rendered.contains(CANARY),
        "the filter the call was given redacts the refusal too: {rendered}"
    );
    Ok(())
}
