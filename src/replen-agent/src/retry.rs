//! Which failures are worth another attempt, and how long to wait first.
//!
//! `SPEC.md` section 4 puts "retry classification" on rung 3, a deterministic
//! heuristic, and `P1.5`'s work list says what it must do: 429, 5xx and a
//! timeout are retryable, with backoff and jitter; everything else is a typed
//! failure.
//!
//! # The classification is the provider's, not a second opinion
//!
//! [`classify`] is [`crate::replen_provider::Error::retryable`] and nothing else. The
//! adapter already knows what its protocol's statuses mean, and a turn loop that
//! re-derived the rule from status codes would be the second place that knows
//! what a 429 is. The one thing this module adds is the vocabulary a report
//! wants: [`Classification`] names the two answers, and a log line can print
//! one.
//!
//! What is *not* retryable is as deliberate as what is. A `400`, a missing
//! capability and an unknown model all fail the same way on the second attempt,
//! so retrying them spends three attempts of budget on a request that will never
//! work. That is the failure the budget exists to make expensive, and it is why
//! [`crate::replen_agent::TurnError::Provider`] carries the error rather than swallowing it. A
//! malformed body is the one that does get a retry, because a truncated stream is
//! often a transport hiccup and `docs/errors.md` gives `provider.bad_response` one
//! attempt before it is terminal.
//!
//! # Backoff, jitter, and why the delay is a pure function
//!
//! The delay for attempt `n` is `min(base * 2^(n-1), cap)` plus a jitter drawn
//! from `(seed, n)`. Both parts are computed, not sampled: there is no clock
//! read, no thread-local random state, and no `rand` dependency. Two
//! consequences, and both are wanted:
//!
//! - A replay of the same run produces the same delays, because the seed is a
//!   parameter. `SPEC.md` section 4: "the same event log yields the same state,
//!   twice".
//! - A test can assert the exact delay instead of asserting a range, which is
//!   the difference between a test that fails when the backoff is wrong and a
//!   test that fails when the machine is slow.
//!
//! The jitter still does its job in production: the daemon seeds it from the
//! session identifier, so two clients that were rate-limited at the same moment
//! do not come back in lockstep.
//!
//! # Waiting is a seam, not a `sleep`
//!
//! The loop never sleeps. It asks a [`Waiter`] to wait, and the waiter answers
//! whether the whole delay elapsed or a cancel cut it short. `replen-testkit`'s
//! clock documentation gives the reason this is separate from [`crate::replen_agent::Clock`]:
//! "a clock that can also sleep ... invites the test to depend on the host's
//! scheduler". [`SystemWait`] is the only implementation that waits, no test
//! uses it, and `crate::replen_agent::testing::NoWait` records what it was asked to wait for.

use std::time::Duration;

use crate::replen_provider::Error;

use crate::replen_agent::cancel::Cancel;
use crate::replen_agent::clock::Millis;

/// Whether a failure is worth another attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Classification {
    /// The same request could succeed.
    Retryable,
    /// The same request will fail the same way.
    Fatal,
}

impl Classification {
    /// Whether this classification allows another attempt.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::Retryable)
    }

    /// The word a log line prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Retryable => "retryable",
            Self::Fatal => "fatal",
        }
    }
}

/// Classify a provider failure.
#[must_use]
pub const fn classify(error: &Error) -> Classification {
    if error.retryable() {
        Classification::Retryable
    } else {
        Classification::Fatal
    }
}

/// The largest attempt count a policy may carry.
///
/// A bound that is itself unbounded is not a bound: eight attempts of an
/// exponential backoff is already more than a minute of waiting, and a
/// configuration typo that says four billion is refused rather than clamped.
pub const MAX_ATTEMPTS: u32 = 8;

/// Why a retry policy was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryPolicyError {
    /// The attempt count is zero: a policy that allows no attempt cannot run.
    NoAttempt,
    /// The attempt count is above [`MAX_ATTEMPTS`].
    TooMany {
        /// What was asked for.
        requested: u32,
        /// The largest accepted count.
        max: u32,
    },
}

impl core::fmt::Display for RetryPolicyError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoAttempt => {
                formatter.write_str("a retry policy must allow at least one attempt")
            }
            Self::TooMany { requested, max } => write!(
                formatter,
                "a retry policy of {requested} attempts is above the maximum of {max}"
            ),
        }
    }
}

impl std::error::Error for RetryPolicyError {}

/// How many attempts to make, and how long to wait between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    attempts: u32,
    base: Millis,
    cap: Millis,
    jitter: Millis,
    seed: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        // Three attempts, a quarter second of base, a cap of eight seconds and a
        // quarter second of spread. The item's shape, not a tuned number: the
        // daemon's configuration layer is where a deployment tunes it.
        Self {
            attempts: 3,
            base: Millis::from_millis(250),
            cap: Millis::from_millis(8_000),
            jitter: Millis::from_millis(250),
            seed: 0,
        }
    }
}

impl RetryPolicy {
    /// A policy of `attempts` attempts, counting the first, at the default
    /// backoff.
    ///
    /// # Errors
    ///
    /// [`RetryPolicyError::NoAttempt`] for zero, [`RetryPolicyError::TooMany`]
    /// above [`MAX_ATTEMPTS`].
    pub fn new(attempts: u32) -> Result<Self, RetryPolicyError> {
        if attempts == 0 {
            return Err(RetryPolicyError::NoAttempt);
        }
        if attempts > MAX_ATTEMPTS {
            return Err(RetryPolicyError::TooMany {
                requested: attempts,
                max: MAX_ATTEMPTS,
            });
        }
        Ok(Self {
            attempts,
            ..Self::default()
        })
    }

    /// One attempt and no retry.
    ///
    /// # Errors
    ///
    /// Never in practice; the signature is [`RetryPolicy::new`]'s so that the
    /// bound is checked in one place.
    pub fn once() -> Result<Self, RetryPolicyError> {
        Self::new(1)
    }

    /// The same policy with a different backoff: `base` for the first retry,
    /// doubling, never above `cap`.
    ///
    /// A base above the cap is not refused: the cap wins, which is the
    /// arithmetic a reader expects from `min`.
    #[must_use]
    pub const fn with_backoff(mut self, base: Millis, cap: Millis) -> Self {
        self.base = base;
        self.cap = cap;
        self
    }

    /// The same policy with up to `jitter` of spread, added to each delay.
    #[must_use]
    pub const fn with_jitter(mut self, jitter: Millis) -> Self {
        self.jitter = jitter;
        self
    }

    /// The same policy drawing its jitter from `seed`.
    #[must_use]
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// How many attempts are allowed, counting the first.
    #[must_use]
    pub const fn attempts(&self) -> u32 {
        self.attempts
    }

    /// The delay before attempt `attempt + 1`, after `attempt` failed.
    ///
    /// `attempt` is 1-based and is the attempt that just failed. A policy asked
    /// for the delay after attempt zero answers zero: there was no failure.
    ///
    /// `error` is the failure being retried, when it is known. A provider that
    /// said `Retry-After` is obeyed when it asks for longer than the backoff:
    /// the provider knows when its own rate limit lifts, and a client that comes
    /// back sooner is the client that gets another 429.
    #[must_use]
    pub fn delay(&self, attempt: u32, error: Option<&Error>) -> Millis {
        if attempt == 0 {
            return Millis::ZERO;
        }
        let doublings = attempt.saturating_sub(1).min(32);
        let grown = self.base.as_millis().saturating_mul(1_u64 << doublings);
        let backoff = Millis::from_millis(grown.min(self.cap.as_millis()));
        let spread = self.jitter_for(attempt);
        let asked = retry_after(error).unwrap_or(Millis::ZERO);
        backoff.saturating_add(spread).max(asked)
    }

    /// The jitter for one attempt, drawn from the seed.
    ///
    /// A pure function of `(seed, attempt)`: see the module documentation.
    fn jitter_for(&self, attempt: u32) -> Millis {
        let span = self.jitter.as_millis();
        if span == 0 {
            return Millis::ZERO;
        }
        Millis::from_millis(draw(self.seed, attempt) % span.saturating_add(1))
    }
}

/// What a provider asked for, when it said.
fn retry_after(error: Option<&Error>) -> Option<Millis> {
    match error {
        Some(Error::RateLimited {
            retry_after: Some(after),
        }) => Some(Millis::from_millis(
            u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
        )),
        _ => None,
    }
}

/// A deterministic draw from `(seed, attempt)`.
///
/// The splitmix64 finaliser, which is a bijection with no state: the same two
/// inputs give the same output on every machine and in every run, and different
/// seeds give uncorrelated answers. That is all a jitter needs, and it is
/// cheaper to read than a random number generator seeded and then thrown away.
fn draw(seed: u64, attempt: u32) -> u64 {
    let mut mixed = seed
        .wrapping_add(0x9E37_79B9_7F4A_7C15)
        .wrapping_mul(u64::from(attempt).wrapping_add(1));
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^ (mixed >> 31)
}

/// A place to wait.
///
/// Answers whether the whole delay elapsed. `false` means a cancel arrived
/// first, which the loop reports as [`crate::replen_agent::StopReason::Cancelled`] rather than
/// as a retry it never made.
pub trait Waiter {
    /// Wait for `delay`, unless `cancel` is set first.
    fn wait(&self, delay: Millis, cancel: &Cancel) -> bool;
}

/// The real waiter: the one implementation that waits.
///
/// A blocking sleep, and it is not a synchronisation primitive: it is the
/// backoff itself, which exists to make a client come back later. It is a seam
/// so that no test waits for a real second and no assertion depends on a
/// scheduler, which is the reason `replen-testkit`'s clock refuses to carry a
/// sleep method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemWait;

impl Waiter for SystemWait {
    fn wait(&self, delay: Millis, cancel: &Cancel) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        if delay.as_millis() > 0 {
            std::thread::sleep(Duration::from_millis(delay.as_millis()));
        }
        !cancel.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_provider::Error;

    use super::{Classification, MAX_ATTEMPTS, RetryPolicy, RetryPolicyError, classify, draw};
    use crate::replen_agent::clock::Millis;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn policy() -> Result<RetryPolicy, RetryPolicyError> {
        RetryPolicy::new(3)
    }

    #[test]
    fn transient_failures_are_retryable_and_client_errors_are_not() -> Fallible {
        let retryable = [
            Error::RateLimited { retry_after: None },
            Error::Server {
                status: 500,
                message: String::new(),
            },
            Error::Server {
                status: 503,
                message: String::new(),
            },
            Error::Transport {
                message: String::from("timed out"),
            },
            // One retry, then terminal: the row `docs/errors.md` gives it.
            Error::bad_response("not JSON"),
        ];
        for error in retryable {
            assert_eq!(
                classify(&error),
                Classification::Retryable,
                "{error} must be retried"
            );
            assert!(classify(&error).is_retryable());
            assert_eq!(classify(&error).label(), "retryable");
        }
        let fatal = [
            Error::Refused {
                status: 400,
                message: String::new(),
            },
            Error::UnknownModel {
                provider: String::from("p"),
                model: String::from("m"),
            },
        ];
        for error in fatal {
            assert_eq!(
                classify(&error),
                Classification::Fatal,
                "{error} must not be retried"
            );
            assert!(!classify(&error).is_retryable());
            assert_eq!(classify(&error).label(), "fatal");
        }
        Ok(())
    }

    #[test]
    fn a_policy_bounds_its_attempt_count() {
        assert_eq!(RetryPolicy::new(0), Err(RetryPolicyError::NoAttempt));
        assert_eq!(
            RetryPolicy::new(MAX_ATTEMPTS + 1),
            Err(RetryPolicyError::TooMany {
                requested: MAX_ATTEMPTS + 1,
                max: MAX_ATTEMPTS
            })
        );
        assert!(RetryPolicy::new(MAX_ATTEMPTS).is_ok());
        assert!(RetryPolicy::once().is_ok());
    }

    #[test]
    fn the_backoff_doubles_and_stops_at_the_cap() -> Fallible {
        let policy = policy()?.with_backoff(Millis::from_millis(100), Millis::from_millis(1_000));
        let no_jitter = policy.with_jitter(Millis::ZERO);
        assert_eq!(no_jitter.delay(0, None), Millis::ZERO);
        assert_eq!(no_jitter.delay(1, None), Millis::from_millis(100));
        assert_eq!(no_jitter.delay(2, None), Millis::from_millis(200));
        assert_eq!(no_jitter.delay(3, None), Millis::from_millis(400));
        assert_eq!(no_jitter.delay(4, None), Millis::from_millis(800));
        assert_eq!(
            no_jitter.delay(5, None),
            Millis::from_millis(1_000),
            "the cap wins"
        );
        assert_eq!(
            no_jitter.delay(u32::MAX, None),
            Millis::from_millis(1_000),
            "an absurd attempt number must not overflow"
        );
        Ok(())
    }

    #[test]
    fn jitter_is_bounded_and_reproducible() -> Fallible {
        let policy = policy()?
            .with_backoff(Millis::from_millis(100), Millis::from_millis(10_000))
            .with_jitter(Millis::from_millis(50))
            .with_seed(7);
        for attempt in 1..=6 {
            let delay = policy.delay(attempt, None).as_millis();
            let base = 100_u64 << (attempt - 1);
            assert!(
                (base..=base + 50).contains(&delay),
                "attempt {attempt}: {delay} is outside [{base}, {}]",
                base + 50
            );
            assert_eq!(
                delay,
                policy.delay(attempt, None).as_millis(),
                "reproducible"
            );
        }
        // Two seeds must not produce the same sequence, or the jitter is a
        // constant and the two clients come back in lockstep.
        let other = policy.with_seed(8);
        let first: Vec<u64> = (1..=6).map(|n| policy.delay(n, None).as_millis()).collect();
        let second: Vec<u64> = (1..=6).map(|n| other.delay(n, None).as_millis()).collect();
        assert_ne!(first, second);
        assert_ne!(draw(1, 1), draw(1, 2));
        Ok(())
    }

    #[test]
    fn a_retry_after_longer_than_the_backoff_is_obeyed() -> Fallible {
        let policy = policy()?
            .with_backoff(Millis::from_millis(100), Millis::from_millis(1_000))
            .with_jitter(Millis::ZERO);
        let asked = Error::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(5)),
        };
        assert_eq!(
            policy.delay(1, Some(&asked)),
            Millis::from_millis(5_000),
            "the provider knows when its limit lifts"
        );
        let short = Error::RateLimited {
            retry_after: Some(std::time::Duration::from_millis(10)),
        };
        assert_eq!(policy.delay(2, Some(&short)), Millis::from_millis(200));
        Ok(())
    }

    #[test]
    fn the_default_policy_is_three_attempts() -> Fallible {
        assert_eq!(RetryPolicy::default().attempts(), 3);
        Ok(())
    }
}
