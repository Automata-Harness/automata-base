//! The properties X7.3 and X7.3b exist for, exercised through the public host
//! API.
//!
//! 1. a sample addon calls a granted tool, and the host records the call;
//! 2. an un-granted capability is a typed refusal naming the addon and the
//!    capability - read, tool, event and render each have a test - and it does
//!    not disable the addon;
//! 3. fuel stops a loop that never returns, and the addon is disabled and
//!    reported rather than taking the daemon down;
//! 4. the output, wall-clock and memory limits each stop a run that would
//!    otherwise exceed them, the wall clock through its watchdog thread and the
//!    output budget through the exported answer as well as the host calls;
//! 5. a component that does not export the world the call names is a load
//!    failure, not a trap the guest caused;
//! 6. the checked-in fixtures match their recorded SHA-256.
//!
//! Every fixture is read from `tests/fixtures/` and every workspace is a
//! [`TempDir`] under `/tmp/opencode`, so nothing here depends on the working
//! directory, on a clock, or on the machine's `/tmp` quota.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use replen_base::replen_addons::{AddonName, Capability, State};
use replen_base::replen_testkit::TempDir;
use replen_base::replen_wasm::{
    AddonCall, FailureKind, Grant, HostCapability, Limits, Refusal, RunStatus, StaticTools,
    WasmHost,
};

/// The addon every fixture pretends to be.
fn addon() -> Result<AddonName, Box<dyn std::error::Error>> {
    Ok(AddonName::parse("triage")?)
}

/// One checked-in component fixture.
fn fixture(name: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-wasm"))
        .join("tests")
        .join("fixtures")
        .join(name);
    Ok(fs::read(path)?)
}

/// A host over a throwaway workspace.
fn host(label: &str, limits: Limits) -> Result<(TempDir, WasmHost), Box<dyn std::error::Error>> {
    let workspace = TempDir::new(label)?;
    let host = WasmHost::new(limits, workspace.path())?;
    Ok((workspace, host))
}

#[test]
fn every_host_function_is_wired() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-host-functions", Limits::new())?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone())
        .with_manifest_capabilities([Capability::EventEmit, Capability::UiPane])
        .with_tool("echo");
    let result = host.run(
        &addon,
        &fixture("host-functions.wasm")?,
        grant,
        "session-functions",
        Box::new(StaticTools::new().with("echo", "hello")),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("done"));
    assert_eq!(
        result.report.kv.get("key").map(String::as_str),
        Some("value")
    );
    assert_eq!(result.report.events.len(), 1);
    assert_eq!(result.report.events[0].name, "tick");
    assert_eq!(result.report.events[0].payload, "payload");
    assert_eq!(result.report.blocks, vec![String::from("block")]);
    assert_eq!(result.report.tool_calls.len(), 1);
    assert!(
        result
            .report
            .logs
            .iter()
            .any(|log| log.message.contains("session-functions triage")),
        "session-info reached the guest: {:?}",
        result.report.logs
    );
    assert_eq!(result.report.refusals, Vec::<Refusal>::new());
    Ok(())
}

#[test]
fn a_granted_tool_call_reaches_the_host() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-granted-tool", Limits::new())?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone()).with_tool("echo");
    let result = host.run(
        &addon,
        &fixture("granted-tool.wasm")?,
        grant,
        "session-granted",
        Box::new(StaticTools::new().with("echo", "hello")),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("hello"));
    assert_eq!(result.report.tool_calls.len(), 1);
    assert_eq!(result.report.tool_calls[0].tool, "echo");
    assert_eq!(
        result.report.tool_calls[0].result.as_deref(),
        Ok("hello"),
        "the tool's answer is the string the guest received"
    );
    assert!(
        result.report.logs.iter().any(|log| log.message == "hello"),
        "the guest logged the answer: {:?}",
        result.report.logs
    );
    assert_eq!(result.report.refusals, Vec::<Refusal>::new());
    assert_eq!(host.state(&addon), State::Enabled);
    Ok(())
}

#[test]
fn capability_denied_names_the_addon_and_the_capability() -> Result<(), Box<dyn std::error::Error>>
{
    let (_workspace, mut host) = host("wasm-capability-denied", Limits::new())?;
    let addon = addon()?;
    // No root and no `fs:read`: the read is the un-granted one.
    let grant = Grant::new(addon.clone());
    let result = host.run(
        &addon,
        &fixture("denied-read.wasm")?,
        grant,
        "session-denied",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Refused(refusal) = result.status else {
        panic!(
            "the denied read did not come back as a refusal: {:?}",
            result.status
        );
    };
    let Refusal::Denied {
        addon: named,
        capability,
    } = &refusal
    else {
        panic!("the denial is not a `denied` refusal: {refusal}");
    };
    assert_eq!(named, "triage");
    assert_eq!(capability, "fs:read");
    assert!(
        result
            .report
            .refusals
            .iter()
            .any(|handed| matches!(handed, Refusal::Denied { .. })),
        "the host records the refusal even when the guest propagates it: {:?}",
        result.report.refusals
    );
    // A refusal is not a trap: the addon can be called again, and it was not
    // disabled for asking for something it does not hold.
    assert_eq!(host.state(&addon), State::Enabled);
    Ok(())
}

/// Run `fixture_name` under a grant that does not carry `capability`, and
/// assert the host answers a typed denial that names the addon and the
/// capability and leaves the addon enabled.
fn assert_denied(
    host: &mut WasmHost,
    addon: &AddonName,
    fixture_name: &str,
    capability: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let result = host.run(
        addon,
        &fixture(fixture_name)?,
        Grant::new(addon.clone()),
        "session-denied",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;
    let RunStatus::Refused(refusal) = result.status else {
        panic!(
            "the denied `{capability}` did not come back as a refusal: {:?}",
            result.status
        );
    };
    let Refusal::Denied {
        addon: named,
        capability: denied,
    } = &refusal
    else {
        panic!("the denial is not a `denied` refusal: {refusal}");
    };
    assert_eq!(named, "triage");
    assert_eq!(denied, capability);
    assert!(
        result
            .report
            .refusals
            .iter()
            .any(|handed| matches!(handed, Refusal::Denied { .. })),
        "the host records the refusal even when the guest propagates it: {:?}",
        result.report.refusals
    );
    assert_eq!(host.state(addon), State::Enabled);
    Ok(())
}

#[test]
fn capability_denied_call_tool_names_the_addon_and_the_capability()
-> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-denied-tool", Limits::new())?;
    let addon = addon()?;
    // `granted-tool.wasm` calls `call-tool("echo", "hello")`; an empty grant
    // names no tool, so the call is the un-granted one.
    assert_denied(&mut host, &addon, "granted-tool.wasm", "tool:call")
}

#[test]
fn capability_denied_emit_event_names_the_addon_and_the_capability()
-> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-denied-event", Limits::new())?;
    let addon = addon()?;
    // `host-functions.wasm` logs and writes its key-value space first, neither
    // of which needs a capability; `emit-event` is the first call the empty
    // grant refuses.
    assert_denied(&mut host, &addon, "host-functions.wasm", "event:emit")
}

#[test]
fn capability_denied_render_block_names_the_addon_and_the_capability()
-> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-denied-render", Limits::new())?;
    let addon = addon()?;
    // `output-flood.wasm` emits one render block; the empty grant refuses the
    // capability before the block is counted.
    assert_denied(&mut host, &addon, "output-flood.wasm", "ui:pane")
}

#[test]
fn a_fuel_starved_loop_is_disabled_not_fatal() -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::new()
        .with_fuel(10_000)
        .with_wall_clock(Duration::from_secs(2));
    let (_workspace, mut host) = host("wasm-fuel-loop", limits)?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone());
    let result = host.run(
        &addon,
        &fixture("fuel-loop.wasm")?,
        grant.clone(),
        "session-fuel",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!("the loop was not stopped: {:?}", result.status);
    };
    assert_eq!(failure.kind, FailureKind::Fuel, "{}", failure.message);
    assert_eq!(host.state(&addon), State::Failed);
    assert_eq!(
        host.failure(&addon).map(|failure| failure.kind),
        Some(FailureKind::Fuel)
    );

    // The next call is refused before the component is compiled or run, with
    // the failure that disabled it. That is the daemon-survives half of the
    // property: the failure is remembered.
    let again = host.run(
        &addon,
        &fixture("fuel-loop.wasm")?,
        grant,
        "session-fuel",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;
    let RunStatus::Disabled(failure) = again.status else {
        panic!("a failed addon ran a second time: {:?}", again.status);
    };
    assert_eq!(failure.kind, FailureKind::Fuel);
    Ok(())
}

#[test]
fn the_output_limit_stops_a_flood() -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::new().with_output(16);
    let (_workspace, mut host) = host("wasm-output-limit", limits)?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone()).with_capability(HostCapability::RenderBlock);
    let result = host.run(
        &addon,
        &fixture("output-flood.wasm")?,
        grant,
        "session-output",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!("the flood was not stopped: {:?}", result.status);
    };
    assert_eq!(failure.kind, FailureKind::OutputSize, "{}", failure.message);
    assert!(
        result.report.refusals.iter().any(|refusal| matches!(
            refusal,
            Refusal::Limit {
                kind: replen_base::replen_wasm::LimitKind::OutputSize,
                ..
            }
        )),
        "the host records the typed limit: {:?}",
        result.report.refusals
    );
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn the_exported_answer_counts_against_the_output_budget() -> Result<(), Box<dyn std::error::Error>>
{
    // `render-upper` returns `HELLO` without calling a host function, so the
    // answer is the only thing the budget can measure. Five bytes fit a
    // five-byte budget and are counted; the same answer under a four-byte
    // budget is refused and not delivered.
    let (_workspace, mut fits) = host("wasm-answer-fits", Limits::new().with_output(5))?;
    let first_addon = addon()?;
    let result = fits.run(
        &first_addon,
        &fixture("render-upper.wasm")?,
        Grant::new(first_addon.clone()),
        "session-answer-fits",
        Box::new(StaticTools::new()),
        AddonCall::Render {
            block: String::from("hello"),
        },
    )?;
    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("HELLO"));
    assert_eq!(
        result.report.output_bytes, 5,
        "the exported answer is counted against the output budget"
    );

    let (_workspace, mut over) = host("wasm-answer-over", Limits::new().with_output(4))?;
    let second_addon = addon()?;
    let result = over.run(
        &second_addon,
        &fixture("render-upper.wasm")?,
        Grant::new(second_addon.clone()),
        "session-answer-over",
        Box::new(StaticTools::new()),
        AddonCall::Render {
            block: String::from("hello"),
        },
    )?;
    let RunStatus::Disabled(failure) = result.status else {
        panic!(
            "a five-byte answer passed a four-byte output budget: {:?}",
            result.status
        );
    };
    assert_eq!(failure.kind, FailureKind::OutputSize, "{}", failure.message);
    assert_eq!(
        result.report.answer, None,
        "an answer over the budget is not delivered"
    );
    assert_eq!(
        result.report.output_bytes, 0,
        "an answer that crossed the budget is not counted as spent"
    );
    assert!(
        result.report.refusals.iter().any(|refusal| matches!(
            refusal,
            Refusal::Limit {
                kind: replen_base::replen_wasm::LimitKind::OutputSize,
                ..
            }
        )),
        "the host records the typed limit: {:?}",
        result.report.refusals
    );
    assert_eq!(over.state(&second_addon), State::Failed);
    Ok(())
}

#[test]
fn the_wall_clock_limit_stops_a_loop_without_fuel() -> Result<(), Box<dyn std::error::Error>> {
    // A zero deadline is the deterministic form of "no time left": the epoch
    // check traps on the first instruction. The production path is the same
    // check driven by the watchdog tick.
    let limits = Limits::new()
        .with_fuel(u64::MAX)
        .with_wall_clock(Duration::ZERO);
    let (_workspace, mut host) = host("wasm-wall-clock", limits)?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("fuel-loop.wasm")?,
        Grant::new(addon.clone()),
        "session-clock",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!("the deadline did not stop the loop: {:?}", result.status);
    };
    assert_eq!(failure.kind, FailureKind::WallClock, "{}", failure.message);
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn the_watchdog_stops_a_loop_at_a_real_deadline() -> Result<(), Box<dyn std::error::Error>> {
    // A non-zero deadline is the production path: `watchdog()` spawns the
    // 10 ms epoch thread, and the expiry is its increments rather than the
    // store's initial deadline. The deadline is short so the test is quick;
    // the assertion is the failure kind, not the elapsed time, because a
    // loaded machine may deliver the tick late.
    let limits = Limits::new()
        .with_fuel(u64::MAX)
        .with_wall_clock(Duration::from_millis(25));
    let (_workspace, mut host) = host("wasm-watchdog", limits)?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("fuel-loop.wasm")?,
        Grant::new(addon.clone()),
        "session-watchdog",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!("the watchdog did not stop the loop: {:?}", result.status);
    };
    assert_eq!(failure.kind, FailureKind::WallClock, "{}", failure.message);
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn a_granted_read_is_scoped_and_returned() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new("wasm-granted-read")?;
    std::fs::write(workspace.join("inside.txt"), b"inside")?;
    let mut host = WasmHost::new(Limits::new(), workspace.path())?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone()).with_read_root(workspace.path())?;
    let result = host.run(
        &addon,
        &fixture("granted-read.wasm")?,
        grant,
        "session-read",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("inside"));
    assert!(
        result.report.logs.iter().any(|log| log.message == "inside"),
        "the guest received the file through the host: {:?}",
        result.report.logs
    );
    assert_eq!(result.report.refusals, Vec::<Refusal>::new());
    Ok(())
}

#[test]
fn a_command_addon_receives_the_users_words() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-command", Limits::new())?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("command-echo.wasm")?,
        Grant::new(addon.clone()),
        "session-command",
        Box::new(StaticTools::new()),
        AddonCall::Command {
            arguments: vec![String::from("hello"), String::from("world")],
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("hello world"));
    Ok(())
}

#[test]
fn a_render_hook_returns_the_rendered_block() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-render", Limits::new())?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("render-upper.wasm")?,
        Grant::new(addon.clone()),
        "session-render",
        Box::new(StaticTools::new()),
        AddonCall::Render {
            block: String::from("hello"),
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer.as_deref(), Some("HELLO"));
    Ok(())
}

#[test]
fn an_event_reaction_runs_for_the_named_event() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-event", Limits::new())?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("event-record.wasm")?,
        Grant::new(addon.clone()),
        "session-event",
        Box::new(StaticTools::new()),
        AddonCall::Event {
            name: String::from("tick"),
            payload: String::from("payload"),
        },
    )?;

    assert_eq!(result.status, RunStatus::Completed);
    assert_eq!(result.report.answer, None);
    assert!(
        result
            .report
            .logs
            .iter()
            .any(|log| log.message == "tick:payload"),
        "the event reached the guest: {:?}",
        result.report.logs
    );
    Ok(())
}

#[test]
fn a_granted_read_over_the_output_budget_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new("wasm-read-budget")?;
    std::fs::write(workspace.join("inside.txt"), vec![b'x'; 256])?;
    let mut host = WasmHost::new(Limits::new().with_output(16), workspace.path())?;
    let addon = addon()?;
    let grant = Grant::new(addon.clone()).with_read_root(workspace.path())?;
    let result = host.run(
        &addon,
        &fixture("granted-read.wasm")?,
        grant,
        "session-read-budget",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!(
            "a 256-byte read passed a 16-byte budget: {:?}",
            result.status
        );
    };
    assert_eq!(failure.kind, FailureKind::OutputSize, "{}", failure.message);
    assert_eq!(result.report.output_bytes, 0, "nothing was read or counted");
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn a_wasi_import_is_refused_before_the_component_runs() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, mut host) = host("wasm-wasi-import", Limits::new())?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("wasi-import.wasm")?,
        Grant::new(addon.clone()),
        "session-wasi",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!("a WASI import was accepted: {:?}", result.status);
    };
    assert_eq!(failure.kind, FailureKind::Load, "{}", failure.message);
    assert!(
        failure.message.contains("wasi:"),
        "the refusal names the import it refused: {}",
        failure.message
    );
    assert!(
        failure.message.contains("replen:addon/host@1.0.0"),
        "the refusal names the only interface the host provides: {}",
        failure.message
    );
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn a_tool_call_to_a_command_component_is_a_load_failure() -> Result<(), Box<dyn std::error::Error>>
{
    let (_workspace, mut host) = host("wasm-wrong-world", Limits::new())?;
    let addon = addon()?;
    // `command-echo.wasm` exports the command world. A tool call asks the
    // component to be the tool world, which it does not export: instantiation
    // fails before the guest runs, and that is a load failure, not a trap.
    let result = host.run(
        &addon,
        &fixture("command-echo.wasm")?,
        Grant::new(addon.clone()),
        "session-wrong-world",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!(
            "a component from another world was instantiated: {:?}",
            result.status
        );
    };
    assert_eq!(failure.kind, FailureKind::Load, "{}", failure.message);
    assert!(
        failure.message.contains("instantiat"),
        "the refusal says the component could not be instantiated: {}",
        failure.message
    );
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

#[test]
fn the_memory_limit_refuses_an_instantiation_that_needs_more()
-> Result<(), Box<dyn std::error::Error>> {
    // One 64 KiB page is below the minimum the Rust guest's linear memory
    // declares, so the store limit refuses instantiation before any code runs.
    let limits = Limits::new().with_memory(64 * 1024);
    let (_workspace, mut host) = host("wasm-memory-limit", limits)?;
    let addon = addon()?;
    let result = host.run(
        &addon,
        &fixture("granted-tool.wasm")?,
        Grant::new(addon.clone()),
        "session-memory",
        Box::new(StaticTools::new()),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;

    let RunStatus::Disabled(failure) = result.status else {
        panic!(
            "the memory limit did not stop instantiation: {:?}",
            result.status
        );
    };
    assert_eq!(failure.kind, FailureKind::Memory, "{}", failure.message);
    assert_eq!(host.state(&addon), State::Failed);
    Ok(())
}

/// Whether `name` is a checked-in component rather than the digest list or this
/// README.
fn is_component(name: &str) -> bool {
    PathBuf::from(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wasm"))
}

/// The checked-in components and the guest source that produced them, against
/// the digest recorded beside them.
///
/// `cargo test -p replen-wasm` must not need a wasm target or `wasm-tools`, so the
/// rebuild cannot be the check. The recorded SHA-256 is: a binary edited by
/// hand, or a guest source changed without the rebuild that should follow it,
/// no longer matches `tests/fixtures/SHA256SUMS`, and the failure names the
/// file.
#[test]
fn the_fixtures_match_their_recorded_sha256() -> Result<(), Box<dyn std::error::Error>> {
    let directory = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-wasm"))
        .join("tests")
        .join("fixtures");
    let recorded = fs::read_to_string(directory.join("SHA256SUMS"))?;
    let mut names = BTreeSet::new();
    for line in recorded.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let digest = fields.next().ok_or("a SHA256SUMS line has no digest")?;
        let name = fields.next().ok_or("a SHA256SUMS line has no file name")?;
        assert!(
            fields.next().is_none(),
            "a SHA256SUMS line has extra fields: {line}"
        );
        assert_eq!(digest.len(), 64, "not a SHA-256 digest: {line}");
        assert!(
            digest
                .chars()
                .all(|digit| digit.is_ascii_hexdigit() && !digit.is_ascii_uppercase()),
            "not a lowercase hexadecimal digest: {line}"
        );
        assert!(names.insert(name.to_owned()), "`{name}` is listed twice");

        let output = Command::new("sha256sum")
            .arg(directory.join(name))
            .output()?;
        assert!(
            output.status.success(),
            "sha256sum could not read `{name}`: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let measured = String::from_utf8(output.stdout)?;
        let measured = measured
            .split_whitespace()
            .next()
            .ok_or("sha256sum printed nothing")?;
        assert_eq!(
            measured, digest,
            "`{name}` does not match its recorded SHA-256; rebuild the fixtures and refresh \
             tests/fixtures/SHA256SUMS"
        );
    }

    let mut present = BTreeSet::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| format!("a fixture name is not UTF-8: {name:?}"))?;
        if is_component(&name) {
            present.insert(name);
        }
    }
    let listed = names
        .iter()
        .filter(|name| is_component(name))
        .cloned()
        .collect::<BTreeSet<_>>();
    assert_eq!(listed, present, "the digest list and the fixtures disagree");
    Ok(())
}
