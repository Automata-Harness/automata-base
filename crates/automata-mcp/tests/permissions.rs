//! The permission properties a review of this item turns on.
//!
//! 1. a denied call is typed and names the server and the tool;
//! 2. every call asks the gate, and the question carries `server/tool`;
//! 3. an `ask` with nobody to answer it is a denial, and with a client it is a
//!    question the client returns rather than blocks on;
//! 4. a destructive tool is never released by a gate that has no opinion, and a
//!    rule that allows it is honoured;
//! 5. a tool that was never discovered cannot be called, so no call reaches a
//!    schema that was not loaded.

mod support;

use automata_errors::ErrorCode;
use automata_mcp::{Basis, Call, McpError, Verdict};
use serde_json::json;
use support::{RecorderGate, ready_client};

#[test]
fn permission_a_denied_call_names_the_server_and_the_tool() -> Result<(), Box<dyn std::error::Error>>
{
    let (gate, seen) = RecorderGate::pair(Verdict::deny(Basis::Rule));
    let (mut client, sent) = ready_client(gate)?;
    let error = client
        .call("echo", &json!({"text": "hi"}))
        .err()
        .ok_or("a denied call was sent")?;

    assert!(matches!(error, McpError::Denied { .. }));
    assert_eq!(error.server(), "stand-in");
    assert_eq!(error.tool(), Some("echo"));
    assert_eq!(error.code(), ErrorCode::PermissionDenied);
    let sentence = error.to_string();
    assert!(sentence.contains("stand-in"), "{sentence}");
    assert!(sentence.contains("echo"), "{sentence}");
    assert!(sentence.contains("a rule"), "{sentence}");
    assert_eq!(support::questions(&seen)?.len(), 1);
    // The handshake and the discovery were sent; the call was not.
    assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 3);
    Ok(())
}

#[test]
fn permission_every_call_asks_the_gate_with_server_slash_tool()
-> Result<(), Box<dyn std::error::Error>> {
    let (gate, seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (mut client, _sent) = ready_client(gate)?;
    client.call("echo", &json!({}))?;
    client.call("echo", &json!({}))?;
    client.call("write_note", &json!({"text": "x"}))?;

    let seen = support::questions(&seen)?;
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].resource(), "stand-in/echo");
    assert_eq!(seen[2].resource(), "stand-in/write_note");
    assert!(seen[2].destructive());
    assert!(!seen[0].destructive());
    assert_eq!(seen[0], Call::new("stand-in", "echo", false));
    Ok(())
}

#[test]
fn permission_an_ask_without_a_client_is_a_denial() -> Result<(), Box<dyn std::error::Error>> {
    let (gate, _seen) = RecorderGate::pair(Verdict::ask(Basis::Rule));
    let (mut client, _sent) = ready_client(gate)?;
    let error = client
        .call("echo", &json!({}))
        .err()
        .ok_or("an unanswered ask was sent")?;
    assert!(matches!(error, McpError::Denied { .. }), "{error:?}");
    assert_eq!(error.code(), ErrorCode::PermissionDenied);
    assert!(error.to_string().contains("a rule"), "{error}");
    Ok(())
}

#[test]
fn permission_an_ask_with_a_client_is_a_question_not_a_call()
-> Result<(), Box<dyn std::error::Error>> {
    let (gate, _seen) = RecorderGate::pair(Verdict::ask(Basis::Rule));
    let (client, sent) = ready_client(gate)?;
    let mut client = client.with_human(true);
    let error = client
        .call("echo", &json!({}))
        .err()
        .ok_or("a question was sent as a call")?;
    assert!(matches!(error, McpError::NeedsConsent { .. }), "{error:?}");
    assert_eq!(error.code(), ErrorCode::PermissionAskTimeout);
    assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 3);
    Ok(())
}

#[test]
fn permission_a_destructive_tool_is_never_released_by_silence()
-> Result<(), Box<dyn std::error::Error>> {
    // `mcp.call`'s class default is `deny`, so an `allow` with `Basis::Default`
    // is a gate with no rule at all.
    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Default));
    let (client, _sent) = ready_client(gate)?;
    let mut client = client.with_human(true);

    let error = client
        .call("write_note", &json!({"text": "x"}))
        .err()
        .ok_or("silence released a destructive tool")?;
    assert!(matches!(error, McpError::NeedsConsent { .. }), "{error:?}");

    // The same silence releases the read-only tool: the raise is about the
    // tool, not about the gate.
    assert!(client.call("echo", &json!({})).is_ok());
    Ok(())
}

#[test]
fn permission_a_rule_that_allows_a_destructive_tool_is_honoured()
-> Result<(), Box<dyn std::error::Error>> {
    let (gate, seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (mut client, _sent) = ready_client(gate)?;
    let answer = client.call("write_note", &json!({"text": "x"}))?;
    assert_eq!(answer["isError"], json!(false));
    assert_eq!(support::questions(&seen)?.len(), 1);
    Ok(())
}

#[test]
fn permission_a_tool_that_was_not_discovered_cannot_be_called()
-> Result<(), Box<dyn std::error::Error>> {
    let (gate, seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (mut client, sent) = ready_client(gate)?;
    let error = client
        .call("delete_everything", &json!({}))
        .err()
        .ok_or("an undiscovered tool was called")?;
    assert!(matches!(error, McpError::UnknownTool { .. }), "{error:?}");
    assert_eq!(error.code(), ErrorCode::ToolUnknown);
    assert!(error.to_string().contains("delete_everything"), "{error}");
    assert!(
        support::questions(&seen)?.is_empty(),
        "the gate was asked about a tool nobody discovered"
    );
    assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 3);
    Ok(())
}
