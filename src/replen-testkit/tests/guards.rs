//! Each guard must catch something. This file is the proof, not the guard.
//!
//! The defect this file exists to prevent is a tripwire that is wired to
//! nothing: a `NoNetwork` that no test ever trips, a `NoClock` that no test ever
//! reads through, a `CountingProvider` that never sees a call. Each guard is
//! therefore exercised twice -- once in the forbidden direction, where it must
//! fail, and once as a control, where the same act must succeed when it is
//! permitted. A guard whose only test is the happy path proves that it compiles.
//!
//! The controls are what make the failures mean something:
//!
//! - the network control opens the *same* loopback socket the guard refused, so
//!   the refusal came from the policy and not from a broken shim;
//! - the clock control reads the real clock on an unarmed thread, so the panic
//!   came from the guard and not from `SystemTime`;
//! - the model control calls the same provider once, so the count is a count of
//!   something.

use std::io::{Read, Write};
use std::net::TcpListener;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_testkit::{
    Clock, CountingProvider, FakeClock, GuardError, Net, NoClock, NoNetwork, Policy, Provider,
    Quirk, Request, ScriptedProvider, SystemClock, TempWorkspace,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

// ------------------------------------------------------------------ network

/// The forbidden direction: a test that opens a socket fails under the guard.
#[test]
fn a_socket_attempt_fails_the_no_network_guard() -> Fallible {
    let guard = NoNetwork::arm();
    // The policy itself is asserted, not just the outcome: a guard armed with
    // a weaker policy would still refuse a public address and would pass a
    // test that only looked at the refusal.
    assert_eq!(guard.net().policy(), Policy::Deny);

    let attempt = guard.net().connect("192.0.2.1:443");
    assert!(attempt.is_err(), "the deny policy must refuse");

    let error = guard.finish().err();
    assert!(
        matches!(error, Some(GuardError::NetworkAttempt { ref target }) if target == "192.0.2.1:443"),
        "the guard must name the target it refused, got {error:?}"
    );
    Ok(())
}

/// The control: the same socket, opened for real, on a handle that allows it.
///
/// Without this test the one above would pass against a shim whose `connect`
/// returned `Err` unconditionally, which would prove nothing about a test that
/// genuinely reached the network.
#[test]
fn the_network_shim_opens_a_real_socket_when_the_policy_allows_it() -> Fallible {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?.to_string();

    let guarded = NoNetwork::arm();
    assert!(
        guarded.net().connect(&address).is_err(),
        "the guard's own handle must refuse even loopback"
    );

    let allowed = Net::loopback_only();
    let mut client = allowed.connect(&address)?;
    let (mut server, _) = listener.accept()?;
    client.write_all(b"ping")?;
    let mut buffer = [0_u8; 4];
    server.read_exact(&mut buffer)?;
    assert_eq!(&buffer, b"ping");
    assert_eq!(allowed.sockets_opened(), 1);
    assert_eq!(allowed.policy(), Policy::LoopbackOnly);
    Ok(())
}

#[test]
fn the_no_network_guard_passes_when_nothing_was_attempted() -> Fallible {
    let guard = NoNetwork::arm();
    // A resolution attempt counts too, which is the case a test forgets.
    assert!(guard.net().resolve("example.com").is_err());
    let error = guard.finish().err();
    assert!(
        matches!(error, Some(GuardError::NetworkAttempt { .. })),
        "a refused resolution is still an attempt, got {error:?}"
    );

    let quiet = NoNetwork::arm();
    quiet.finish()?;
    Ok(())
}

// -------------------------------------------------------------------- model

/// The forbidden direction: a code path that consulted a model fails.
#[test]
fn a_model_call_fails_the_counting_guard() -> Fallible {
    let mut provider = CountingProvider::new(ScriptedProvider::for_quirk(Quirk::CacheReported));
    let request = Request::streaming("mock-1");
    let turn = provider.complete(&request);
    assert!(turn.is_ok(), "the scripted turn must play: {turn:?}");
    assert_eq!(provider.calls(), 1);

    let error = provider.finish_zero().err();
    assert!(
        matches!(
            error,
            Some(GuardError::ModelCall {
                calls: 1,
                ref first
            }) if first == "mock:mock-1"
        ),
        "the guard must report the count and the first request, got {error:?}"
    );
    Ok(())
}

/// The control: the same provider, never asked, passes.
#[test]
fn the_counting_guard_passes_when_no_model_was_called() -> Fallible {
    let provider: CountingProvider<ScriptedProvider> =
        CountingProvider::new(ScriptedProvider::new(Vec::new()));
    assert_eq!(provider.calls(), 0);
    provider.finish_zero()?;
    Ok(())
}

// -------------------------------------------------------------------- clock

/// A function shaped like the code under test: it takes the clock it was given.
fn decide_from_the_clock(clock: &dyn Clock) -> u64 {
    clock.now().as_millis()
}

/// The forbidden direction, and the wiring bug it exists for: the code under
/// test was handed the real clock when it should have been handed the fake one.
#[test]
fn a_wiring_bug_that_hands_the_real_clock_to_the_code_under_test_is_caught() {
    let guard = match NoClock::arm() {
        Ok(guard) => guard,
        Err(error) => panic!("arming must succeed on a fresh thread: {error}"),
    };

    let caught = std::panic::catch_unwind(|| decide_from_the_clock(&SystemClock));
    assert!(
        caught.is_err(),
        "reading the real clock under the guard must panic"
    );

    // The control: the same function, the fake clock, no panic and a value the
    // test chose.
    let value = decide_from_the_clock(guard.clock());
    assert_eq!(value, FakeClock::epoch().now().as_millis());
}

/// The forbidden direction, second shape: the code under test did take the
/// injected clock, and read it. A decision that consumes a timestamp cannot be
/// replayed from the log alone, so this fails too.
#[test]
fn a_clock_read_through_the_injected_clock_fails_the_guard() {
    let guard = match NoClock::arm() {
        Ok(guard) => guard,
        Err(error) => panic!("arming must succeed on a fresh thread: {error}"),
    };
    let _ = decide_from_the_clock(guard.clock());
    let error = guard.finish().err();
    assert!(
        matches!(error, Some(GuardError::ClockRead { reads: 1 })),
        "unexpected: {error:?}"
    );
}

/// The control: with no guard armed, the real clock works. Without this the
/// panic test would pass on a `SystemClock` that always panicked.
#[test]
fn the_real_clock_works_when_no_guard_is_armed() -> Fallible {
    let now = SystemClock.now();
    assert!(
        now.as_millis() > 1_600_000_000_000,
        "the real clock must read a plausible time, got {now}"
    );
    Ok(())
}

/// The guard is per thread, or one test's guard would make a concurrent test
/// panic. `cargo test` runs tests on their own threads, so this is load-bearing.
#[test]
fn the_clock_guard_does_not_reach_another_thread() -> Fallible {
    let guard = NoClock::arm()?;
    let handle = std::thread::spawn(|| std::panic::catch_unwind(|| SystemClock.now()).is_ok());
    let other_thread_was_free = handle
        .join()
        .map_err(|_| String::from("the spawned thread panicked"))?;
    assert!(
        other_thread_was_free,
        "an armed guard on this thread must not arm another"
    );
    drop(guard);
    Ok(())
}

/// A guard is worth its name only if a test that means to break it is caught
/// with a workspace in hand: the three fakes compose, and a fixture that
/// writes to the filesystem does not accidentally need the network or the
/// clock.
#[test]
fn a_fixture_run_needs_no_clock_no_socket_and_no_model() -> Fallible {
    let clock_guard = NoClock::arm()?;
    let network_guard = NoNetwork::arm();
    let provider: CountingProvider<ScriptedProvider> =
        CountingProvider::new(ScriptedProvider::new(Vec::new()));

    let workspace = TempWorkspace::fixture("guards-compose")?;
    let note = workspace.read(&format!("{WORKSPACE_MARKER}/vault/index.md"))?;
    assert!(note.contains("[[notes/architecture]]"));
    workspace.write("repo/notes.txt", "written by the fixture")?;
    assert_eq!(workspace.read("repo/notes.txt")?, "written by the fixture");

    provider.finish_zero()?;
    network_guard.finish()?;
    clock_guard.finish()?;
    Ok(())
}
