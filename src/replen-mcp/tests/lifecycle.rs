//! Health, idle shutdown, the restart bound and the stderr artifact.
//!
//! 1. a server whose transport stopped answering is dead, and its calls are
//!    `mcp.server_unavailable`;
//! 2. an idle shutdown closes the transport and a restart handshakes again;
//! 3. the restart budget is a bound: past it the client stays dead and says how
//!    many attempts it was given;
//! 4. a child's stderr reaches the artifact the spec named, because a server that
//!    dies silently is a server nobody can diagnose.

#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/gate.rs"]
mod gate;
#[path = "support/noisy.rs"]
mod noisy;
#[path = "support/scripted.rs"]
mod scripted;

use fixture::Fixture;
use gate::RecorderGate;
use replen_base::replen_errors::ErrorCode;
use replen_base::replen_mcp::{Basis, Client, Health, McpError, StdioTransport, Verdict};
use scripted::{ScriptedTransport, info_result, tools_result};
use serde_json::json;

#[test]
fn lifecycle_a_server_that_stopped_answering_is_dead_and_unavailable()
-> Result<(), Box<dyn std::error::Error>> {
    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (transport, _sent) =
        ScriptedTransport::pair("stand-in", vec![info_result(), tools_result()]);
    let mut client = Client::new("stand-in", transport, gate);
    client.initialize()?;
    client.discover()?;
    assert_eq!(client.health(), Health::Running);

    let error = client
        .ping()
        .err()
        .ok_or("a server with no reply answered")?;
    assert!(matches!(error, McpError::Unavailable { .. }), "{error:?}");
    assert_eq!(client.health(), Health::Dead);

    let error = client
        .call("echo", &json!({}))
        .err()
        .ok_or("a dead server answered a call")?;
    assert!(matches!(error, McpError::Unavailable { .. }), "{error:?}");
    assert_eq!(error.code(), ErrorCode::McpServerUnavailable);
    assert!(error.to_string().contains("dead"), "{error}");
    Ok(())
}

#[test]
fn lifecycle_idle_shutdown_closes_and_a_restart_handshakes_again()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("lifecycle-restart")?;
    let launcher = fixture::launcher(&fixture)?;
    let python = fixture::python()?;
    let server = fixture::stand_in_server(&fixture, &tools_result()["tools"])?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()]);

    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let mut client = Client::new("stand-in", Box::new(StdioTransport::spawn(&spec)?), gate);
    client.initialize()?;
    assert_eq!(client.discover()?, 2);
    client.idle_shutdown()?;
    assert_eq!(client.health(), Health::Idle);

    let info = client.restart(Box::new(StdioTransport::spawn(&spec)?))?;
    assert_eq!(info.name(), "stand-in");
    assert_eq!(client.health(), Health::Running);
    assert_eq!(client.restarts(), 1);
    // The index survives the restart, and the second discovery is idempotent.
    assert_eq!(client.index().len(), 2);
    assert_eq!(client.discover()?, 2);
    assert_eq!(client.index().len(), 2);
    client.idle_shutdown()?;
    Ok(())
}

#[test]
fn lifecycle_the_restart_budget_is_a_bound() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("lifecycle-budget")?;
    let launcher = fixture::launcher(&fixture)?;
    let python = fixture::python()?;
    let server = fixture::stand_in_server(&fixture, &tools_result()["tools"])?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()]);

    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let mut client = Client::new("stand-in", Box::new(StdioTransport::spawn(&spec)?), gate)
        .with_restart_budget(1);
    client.initialize()?;

    client.restart(Box::new(StdioTransport::spawn(&spec)?))?;
    assert_eq!(client.restarts(), 1);

    let error = client
        .restart(Box::new(StdioTransport::spawn(&spec)?))
        .err()
        .ok_or("a restart past the budget was allowed")?;
    assert!(
        matches!(error, McpError::RestartExhausted { attempts: 1, .. }),
        "{error:?}"
    );
    assert_eq!(error.code(), ErrorCode::McpServerUnavailable);
    assert!(error.to_string().contains("budget of 1"), "{error}");
    client.idle_shutdown()?;
    Ok(())
}

#[test]
fn lifecycle_a_childs_stderr_reaches_its_artifact() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("lifecycle-stderr")?;
    let launcher = fixture::launcher(&fixture)?;
    let python = fixture::python()?;
    let server = noisy::noisy_server(&fixture, &tools_result()["tools"], "stand-in: starting")?;
    let spec = fixture::spec(&fixture, "stand-in", &launcher, &python)?
        .with_args(vec![server.into_os_string()]);

    let (gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let mut client = Client::new("stand-in", Box::new(StdioTransport::spawn(&spec)?), gate);
    client.initialize()?;
    client.idle_shutdown()?;

    let artifact = std::fs::read_to_string(fixture.join("stderr.log"))?;
    assert!(artifact.contains("stand-in: starting"), "{artifact}");
    Ok(())
}
