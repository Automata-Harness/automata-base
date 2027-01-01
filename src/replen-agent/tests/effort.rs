//! The session effort choice reaches the provider request.
//!
//! The setter (`Agent::with_reasoning`) is applied in `request_from`, after
//! the compile, so the recorded wire body carries the chosen level.
//! Removing the setter - reasoning stays None - reds these tests: the
//! body would carry no `reasoning_effort` at all.

#[path = "support/effort.rs"]
mod support;

use replen_base::replen_agent::testing::NoWait;
use replen_base::replen_agent::{Agent, FakeClock, RetryPolicy};
use replen_base::replen_provider::{Conversation, ReasoningEffort, Scripted};
use support::{MODEL, answer, ledger, provider, who};

type Fallible = Result<(), Box<dyn std::error::Error>>;

fn recorded_effort(
    provider: &replen_base::replen_provider::CompatibleProvider<
        replen_base::replen_provider::ScriptedTransport,
    >,
    index: usize,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let sent = provider.transport().sent();
    let request = sent
        .get(index)
        .ok_or_else(|| format!("no request {index} was sent"))?;
    let body = request
        .json()
        .ok_or_else(|| "the recorded request was not JSON".to_owned())?;
    Ok(body
        .get("reasoning_effort")
        .and_then(|value| value.as_str())
        .map(str::to_owned))
}

#[test]
fn effort_the_chosen_level_reaches_the_recorded_request() -> Fallible {
    let provider = provider(vec![Scripted::body(answer("hello"))]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reasoning(Some(ReasoningEffort::Max));
    let mut conversation = Conversation::new();
    conversation.user("think hard");
    let run = agent.run(&mut conversation)?;
    assert_eq!(run.text(), "hello");
    assert_eq!(
        recorded_effort(&provider, 0)?,
        Some(String::from("max")),
        "the recorded request body carries the session chosen level"
    );
    Ok(())
}

#[test]
fn effort_no_choice_sends_no_level() -> Fallible {
    let provider = provider(vec![Scripted::body(answer("hello"))]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL);
    let mut conversation = Conversation::new();
    conversation.user("say hello");
    agent.run(&mut conversation)?;
    assert_eq!(recorded_effort(&provider, 0)?, None);
    Ok(())
}

#[test]
fn effort_a_retry_resends_the_same_level() -> Fallible {
    // The daemon exercises this path, not a routing cascade: Agent::ask
    // retries under its policy and resends the one prepared request. The
    // level rides that request, so the retry is asked at the same effort.
    // A routing cascade preserves it the same way, by resending one
    // request; that path is replen-routing fallback test, not this one.
    let provider = provider(vec![
        Scripted::status(429, "slow down"),
        Scripted::body(answer("hello")),
    ]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();
    let retry = RetryPolicy::new(2)?;
    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_reasoning(Some(ReasoningEffort::High))
        .with_waiter(&waiter)
        .with_retry(retry);
    let mut conversation = Conversation::new();
    conversation.user("think hard");
    let run = agent.run(&mut conversation)?;
    assert_eq!(run.text(), "hello");
    assert_eq!(recorded_effort(&provider, 0)?, Some(String::from("high")));
    assert_eq!(
        recorded_effort(&provider, 1)?,
        Some(String::from("high")),
        "the retry must not downgrade the effort"
    );
    Ok(())
}
