//! The property the whole determinism claim rests on: the same run twice is
//! the same run.
//!
//! `SPEC.md` section 4: "A run is reproducible when the same event log yields
//! the same state, twice." This file runs a small agent-shaped loop twice and
//! compares everything a golden file would record: the state digest, the token
//! counts, and how many times the model was asked.
//!
//! The second run starts at a *different wall-clock time*, which is the point.
//! If any step read the clock, the digests would differ. The negative control at
//! the bottom proves the comparison can fail, because a test that compares two
//! things which are equal by construction -- two calls to the same constant --
//! is a test that asserts nothing.
//!
//! The real clock is forbidden twice, because the two ways to reach it need
//! different instruments. `NoClock` is armed around the evidence run, so a
//! `SystemClock` handed to the code under test panics. A direct
//! `std::time::SystemTime::now()` cannot be intercepted from safe Rust, so
//! `tests/source_checks.rs` refuses `std::time` in any test file: folding the
//! host clock into the state is a red suite, not a flake that passes most of
//! the time.

use replen_base::replen_testkit::{
    Clock, CountingProvider, FakeClock, Millis, NoClock, Provider, Quirk, Request,
    ScriptedProvider, SeededRng, Step, SystemClock, Turn, hash,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// What a run leaves behind.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// Everything the run would persist, folded into one fixed-width value.
    digest: String,
    /// Input tokens billed across the run.
    input_tokens: u64,
    /// Output tokens billed across the run.
    output_tokens: u64,
    /// Reasoning tokens, counted once.
    reasoning_tokens: u64,
    /// Cache reads, counted once.
    cache_read_tokens: u64,
    /// How many turns the model was asked for.
    model_calls: u64,
    /// How many times the clock was read. Must be zero.
    clock_reads: u64,
}

/// The script: three turns, each carrying a different provider quirk.
///
/// Chosen so that every field of [`Outcome`] is non-zero and the totals are
/// checkable by hand:
///
/// | turn | text | tool calls | in | out | reasoning | cache |
/// |---|---|---|---|---|---|---|
/// | 1 | looking | 1 | 0 | 0 | 0 | 0 |
/// | 2 | cached | 0 | 100 | 20 | 0 | 64 |
/// | 3 | thinking | 0 | 100 | 70 | 40 | 0 |
fn script() -> Vec<Step> {
    [
        Quirk::StopReasonAfterToolCalls,
        Quirk::CacheReported,
        Quirk::ReasoningSeparate,
    ]
    .into_iter()
    .map(|quirk| Step::Turn(quirk.turn()))
    .collect()
}

/// Whether one run may consult the clock.
#[derive(Clone, Copy)]
enum ClockAccess {
    Allowed,
    Frozen,
}

/// One run: a fixed seed, a fixed start time, and a choice about whether the
/// run is allowed to consult the clock.
///
/// `reads_the_clock` exists only for the negative control. Nothing in the real
/// path passes `true`.
fn run(
    seed: u64,
    started_at: u64,
    reads_the_clock: ClockAccess,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let clock = FakeClock::at(started_at);
    let mut rng = SeededRng::seeded(seed);
    let mut provider = CountingProvider::new(ScriptedProvider::new(script()));

    let mut state = String::new();
    let mut input_tokens = 0_u64;
    let mut output_tokens = 0_u64;
    let mut reasoning_tokens = 0_u64;
    let mut cache_read_tokens = 0_u64;

    for turn_number in 0..3_u64 {
        let request = Request::streaming("mock-1");
        let turn: Turn = provider.complete(&request)?;
        let completion = turn.completion;

        state.push_str(&completion.text);
        state.push('|');
        for call in &completion.tool_calls {
            state.push_str(&call.id);
            state.push(':');
            state.push_str(&call.name);
            state.push(':');
            state.push_str(&call.arguments);
            state.push(';');
        }
        state.push('|');
        state.push_str(completion.stop.label());
        state.push('|');
        state.push_str(&turn_number.to_string());

        input_tokens = input_tokens.saturating_add(completion.tokens.input);
        output_tokens = output_tokens.saturating_add(completion.tokens.output);
        reasoning_tokens = reasoning_tokens.saturating_add(completion.tokens.reasoning);
        cache_read_tokens = cache_read_tokens.saturating_add(completion.tokens.cache_read);
    }

    // The generator is part of the state: a run that shuffled its candidate
    // list differently would take a different path, so the shuffle is folded in.
    let mut candidates: Vec<u64> = (0..8).collect();
    rng.shuffle(&mut candidates);
    for candidate in &candidates {
        state.push_str(&candidate.to_string());
        state.push(',');
    }

    if matches!(reads_the_clock, ClockAccess::Allowed) {
        state.push_str(&clock.now().to_string());
    }

    Ok(Outcome {
        digest: hash::hex64(state.as_bytes()),
        input_tokens,
        output_tokens,
        reasoning_tokens,
        cache_read_tokens,
        model_calls: provider.calls(),
        clock_reads: clock.reads(),
    })
}

/// The evidence line: the same run twice yields identical state and identical
/// token counts.
///
/// The two runs differ in the only thing a host can vary under a test -- the
/// wall-clock time at which they start -- and in nothing else.
#[test]
fn same_run_twice_identical() -> Fallible {
    // The guard is the wiring assertion: the run below is the real path, so a
    // `SystemClock` inside it panics instead of quietly reading the host. The
    // source check covers the other reach into the wall clock (`SystemTime`);
    // safe Rust cannot intercept that one at runtime.
    let guard = NoClock::arm()?;

    // Prove the guard is *armed*, not merely constructed: deleting the line
    // above makes this read succeed and fails the test. Without this, the
    // arming could be removed and the suite would stay green, because the run
    // never happens to read the real clock on a correct day.
    let caught = std::panic::catch_unwind(|| SystemClock.now());
    assert!(
        caught.is_err(),
        "NoClock must be armed around the determinism run"
    );

    let first = run(7, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;
    let second = run(
        7,
        Millis::EPOCH.saturating_add(86_400_000).as_millis(),
        ClockAccess::Frozen,
    )?;
    guard.finish()?;

    assert_eq!(first, second, "the two runs must be the same run");
    Ok(())
}

/// The same property, stated as the assertions a golden file would make, so a
/// regression names the field that moved instead of printing two digests.
#[test]
fn same_run_twice_identical_field_by_field() -> Fallible {
    let first = run(7, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;
    let second = run(7, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;

    assert_eq!(first.digest, second.digest);
    assert_eq!(first.input_tokens, second.input_tokens);
    assert_eq!(first.output_tokens, second.output_tokens);
    assert_eq!(first.reasoning_tokens, second.reasoning_tokens);
    assert_eq!(first.cache_read_tokens, second.cache_read_tokens);
    assert_eq!(first.model_calls, second.model_calls);
    assert_eq!(first.clock_reads, second.clock_reads);
    Ok(())
}

/// The run is not vacuous: every field has the value the script says it should,
/// and none of them is zero by accident.
#[test]
fn the_run_measures_something() -> Fallible {
    let outcome = run(7, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;

    assert_eq!(outcome.digest.len(), 16, "a fixed-width digest");
    assert_eq!(outcome.input_tokens, 200, "100 + 100 across turns 2 and 3");
    assert_eq!(
        outcome.output_tokens, 90,
        "20 + 70: turn 3 reported 30 plus 40 of reasoning it counted apart"
    );
    assert_eq!(outcome.reasoning_tokens, 40, "reported once, on turn 3");
    assert_eq!(outcome.cache_read_tokens, 64, "reported once, on turn 2");
    assert_eq!(outcome.model_calls, 3, "one per turn");
    assert_eq!(outcome.clock_reads, 0, "a reproducible run reads no clock");
    Ok(())
}

/// The negative control: a run that *does* fold the clock into its state is not
/// reproducible. Without this, `same_run_twice_identical` would also pass if
/// the digest were a constant.
#[test]
fn a_run_that_reads_the_clock_is_not_identical() -> Fallible {
    let first = run(7, Millis::EPOCH.as_millis(), ClockAccess::Allowed)?;
    let second = run(
        7,
        Millis::EPOCH.saturating_add(86_400_000).as_millis(),
        ClockAccess::Allowed,
    )?;

    assert_eq!(first.clock_reads, 1);
    assert_ne!(
        first.digest, second.digest,
        "a run that read the clock must not replay"
    );
    Ok(())
}

/// The second negative control: the seed reaches the state, so the comparison
/// is sensitive to the generator as well as to the clock.
#[test]
fn a_run_with_another_seed_is_not_identical() -> Fallible {
    let first = run(7, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;
    let other = run(8, Millis::EPOCH.as_millis(), ClockAccess::Frozen)?;

    assert_ne!(first.digest, other.digest);
    assert_eq!(
        first.input_tokens, other.input_tokens,
        "the tokens do not move"
    );
    Ok(())
}
