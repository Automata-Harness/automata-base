//! Retry: a retry is a spend, and a fatal failure is not a retry.
//!
//! `P1.5`'s second property, and the mutation that proves it is recorded in the
//! item's report.

#[path = "support/retry.rs"]
mod support;

use replen_base::replen_agent::{
    Agent, Cancel, FakeClock, Millis, RetryPolicy, StopReason, TurnError, Waiter, testing::NoWait,
};
use replen_base::replen_provider::{
    CompatibleProvider, Conversation, Error as ProviderError, Scripted, ScriptedTransport,
};
use support::{MODEL, answer, answer_with_usage, error_chunk, ledger, table, usage_chunk, who};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A provider over `script`.
fn provider(script: Vec<Scripted>) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(
        ScriptedTransport::new(script),
        "https://example/v1",
        table(),
    )
}

/// A retry that reserved nothing would be an unbudgeted spend.
///
/// The pool is one credit of `300_000` weighted tokens and a turn reserves
/// `250_000`, so exactly one attempt fits. The first attempt is billed for the
/// tokens that arrived before the stream failed - `20_000` fresh input tokens at
/// weight 4 - which leaves `220_000`: not enough for the retry's reservation. The
/// run must stop with the budget as the reason, and the provider must not have
/// been asked a second time.
#[test]
fn retry_respects_budget() -> Fallible {
    let provider = provider(vec![
        Scripted::chunked(vec![usage_chunk(20_000, 0), error_chunk("upstream reset")]),
        // A decoy: if the retry reached the provider, the run would answer and
        // the test would pass for the wrong reason.
        Scripted::body(answer("the retry should never have been sent")),
    ]);
    let ledger = ledger(1, 300_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_retry(RetryPolicy::new(3)?);
    let mut conversation = Conversation::new();
    conversation.user("work");
    let run = agent.run(&mut conversation)?;

    assert_eq!(
        run.stop(),
        StopReason::Budget {
            requested: 250_000,
            available: 220_000,
        },
        "the retry must be refused by the pool, not paid for"
    );
    assert_eq!(run.code(), "stop.budget");
    assert!(
        run.stop().is_limit(),
        "a budget refusal is a limit, not a failure"
    );
    assert_eq!(
        provider.transport().sends(),
        1,
        "the retry reached the provider without reserving: {} requests were sent",
        provider.transport().sends()
    );
    // The failed turn was billed for what arrived, and nothing else was spent.
    assert_eq!(ledger.snapshot().spent, 80_000);
    assert_eq!(ledger.snapshot().reserved, 0, "a reservation was leaked");
    assert_eq!(run.weighted(), 80_000);
    assert_eq!(run.turn_count(), 1);
    let settlement = run.turns()[0]
        .settlement()
        .ok_or("a failed turn that was billed must settle")?;
    assert_eq!(settlement.actual, 80_000);
    assert_eq!(settlement.overrun, 0);
    Ok(())
}

#[test]
fn a_retry_reserves_again_and_settles_again() -> Fallible {
    let provider = provider(vec![
        Scripted::status(503, "overloaded"),
        Scripted::body(answer_with_usage("done", 1_000, 100)),
    ]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_retry(RetryPolicy::new(2)?);
    let mut conversation = Conversation::new();
    conversation.user("work");
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert_eq!(run.text(), "done");
    assert_eq!(provider.transport().sends(), 2);
    assert_eq!(run.turn_count(), 2, "two attempts, two records");
    assert_eq!(run.turns()[0].call(), 1);
    assert_eq!(run.turns()[0].attempt(), 1);
    assert_eq!(run.turns()[1].attempt(), 2);
    assert_eq!(
        run.turns()[0].settlement(),
        None,
        "a request the provider refused cost nothing, so its reservation was released"
    );
    // 1_000 fresh input at weight 4 and 100 output at weight 12.
    assert_eq!(ledger.snapshot().spent, 5_200);
    assert_eq!(ledger.snapshot().available, 994_800);
    assert_eq!(run.weighted(), 5_200);
    assert_eq!(waiter.waits(), 1, "one retry, one wait");
    Ok(())
}

#[test]
fn a_fatal_failure_is_not_retried() -> Fallible {
    let provider = provider(vec![
        Scripted::status(400, "bad schema"),
        Scripted::body(answer("unreachable")),
    ]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_retry(RetryPolicy::new(3)?);
    let mut conversation = Conversation::new();
    let error = agent.run(&mut conversation).err();

    let Some(error) = error else {
        return Err("a 400 must fail the run".into());
    };
    assert_eq!(
        error,
        TurnError::Provider {
            error: ProviderError::Refused {
                status: 400,
                message: String::from("bad schema"),
            }
        }
    );
    assert_eq!(error.code(), "provider.refused");
    assert_eq!(provider.transport().sends(), 1, "a 400 is not retried");
    assert_eq!(waiter.waits(), 0, "a fatal failure waits for nothing");
    assert_eq!(ledger.snapshot().spent, 0);
    assert_eq!(ledger.snapshot().reserved, 0);
    Ok(())
}

#[test]
fn exhausted_retries_are_a_typed_failure() -> Fallible {
    let provider = provider(vec![
        Scripted::status(503, "overloaded"),
        Scripted::status(503, "overloaded"),
        Scripted::status(503, "overloaded"),
        Scripted::body(answer("unreachable")),
    ]);
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_retry(RetryPolicy::new(3)?);
    let mut conversation = Conversation::new();
    let error = agent.run(&mut conversation).err();

    let Some(error) = error else {
        return Err("three 503s must fail the run".into());
    };
    assert_eq!(
        error,
        TurnError::RetriesExhausted {
            attempts: 3,
            last: ProviderError::Server {
                status: 503,
                message: String::from("overloaded"),
            },
        }
    );
    assert_eq!(error.code(), "agent.retries_exhausted");
    assert_eq!(provider.transport().sends(), 3);
    assert_eq!(
        waiter.waits(),
        2,
        "a wait before each retry, and none before the first attempt"
    );
    assert_eq!(ledger.snapshot().reserved, 0);
    Ok(())
}

#[test]
fn the_backoff_doubles_between_attempts() -> Fallible {
    let provider = provider(vec![
        Scripted::status(503, "overloaded"),
        Scripted::status(503, "overloaded"),
        Scripted::status(503, "overloaded"),
    ]);
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();
    let policy = RetryPolicy::new(3)?
        .with_backoff(Millis::from_millis(100), Millis::from_millis(10_000))
        .with_jitter(Millis::ZERO);

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_retry(policy);
    let mut conversation = Conversation::new();
    let _ = agent.run(&mut conversation);

    assert_eq!(
        waiter.delays(),
        vec![Millis::from_millis(100), Millis::from_millis(200)],
        "the backoff doubles and the waiter is asked, not slept"
    );
    Ok(())
}

/// A waiter that cancels the run the first time it is asked to wait.
///
/// The cancel has to be observed during the wait, and a test that waited for a
/// real second to prove it would be a test about the scheduler.
struct CancelOnWait<'a> {
    inner: &'a NoWait,
    cancel: Cancel,
}

impl Waiter for CancelOnWait<'_> {
    fn wait(&self, delay: Millis, cancel: &Cancel) -> bool {
        self.cancel.cancel();
        self.inner.wait(delay, cancel)
    }
}

#[test]
fn a_cancel_during_a_wait_stops_the_run() -> Fallible {
    let provider = provider(vec![
        Scripted::status(503, "overloaded"),
        Scripted::body(answer("unreachable")),
    ]);
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();
    let nowait = NoWait::new();
    let cancel = Cancel::new();
    let waiter = CancelOnWait {
        inner: &nowait,
        cancel: cancel.clone(),
    };

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reserve(250_000)
        .with_waiter(&waiter)
        .with_cancel(cancel)
        .with_retry(RetryPolicy::new(3)?);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Cancelled);
    assert_eq!(
        provider.transport().sends(),
        1,
        "the retry must not be sent after the cancel"
    );
    assert_eq!(
        ledger.snapshot().reserved,
        0,
        "the cancelled run left a reservation behind"
    );
    Ok(())
}
