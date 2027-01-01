//! Time as a parameter: one trait to inject, one fake to test with.
//!
//! `SPEC.md` section 4 makes replay determinism a correctness property, and a
//! wall-clock read inside the turn loop is the classic way to lose it: the same
//! event log yields two states because the second run crossed a timeout. So the
//! loop never reads the platform. It is handed a [`Clock`], and every deadline
//! it computes is a subtraction on [`Millis`] values it was given.
//!
//! This mirrors `replen-testkit`'s clock on purpose. The census in
//! `scripts/scaffold.py` does not declare `replen-testkit` for this crate, and a
//! manifest is not this item's to widen, so the two types are the same shape
//! rather than the same type. When the daemon wires the loop up it hands over
//! whichever clock it owns; a test hands over [`FakeClock`] and moves time by
//! hand.
//!
//! # Why [`Clock`] has one method
//!
//! `replen-testkit`'s own documentation gives the reason and it holds here: a clock
//! that can also sleep, or return a monotonic instant, invites the test to
//! depend on the host's scheduler. Waiting is [`crate::replen_agent::Waiter`]'s job, which is
//! a separate seam precisely so a test can prove the backoff without waiting.

use core::fmt;
use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

/// A count of milliseconds, used both as an instant and as a span.
///
/// One type for both, because the alternative is an arithmetic that converts
/// between them and gets the conversion wrong: a deadline is `start + span` and
/// a remaining time is `deadline - now`, and both are subtractions on the same
/// numbers. A newtype rather than a bare `u64` so a span cannot be passed where
/// an instant is meant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Millis(u64);

impl Millis {
    /// Zero: the epoch, or no time at all.
    pub const ZERO: Self = Self(0);

    /// A point in time, or a span, of `millis` milliseconds.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The number of milliseconds.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// This value, `by` milliseconds later or longer. Saturating.
    #[must_use]
    pub const fn saturating_add(self, by: Self) -> Self {
        Self(self.0.saturating_add(by.0))
    }

    /// This value, `by` milliseconds earlier or shorter, floored at zero.
    ///
    /// Floored rather than wrapping: a clock that went backwards must read as
    /// "no time has passed", never as an enormous elapsed time that trips a
    /// limit nobody reached.
    #[must_use]
    pub const fn saturating_sub(self, by: Self) -> Self {
        Self(self.0.saturating_sub(by.0))
    }

    /// Whether at least `span` has passed since `self`.
    #[must_use]
    pub const fn elapsed_at_least(self, now: Self, span: Self) -> bool {
        now.saturating_sub(self).as_millis() >= span.as_millis()
    }
}

impl fmt::Display for Millis {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// A source of time.
///
/// Deliberately one method: see the module documentation.
pub trait Clock {
    /// The current time.
    fn now(&self) -> Millis;
}

/// The real clock: the one implementation that reads the platform.
///
/// The daemon hands this to a run it starts for real. Nothing in this crate's
/// tests uses it, because a test that reads the host's clock cannot assert a
/// deadline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        Millis::from_millis(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

/// A clock a test controls, which counts how often it was read.
///
/// Public rather than `#[cfg(test)]` for the reason `replen-provider` gives about
/// its scripted transport: the integration tests in `tests/` are another crate
/// and need the same double, and a double that only exists inside one crate's
/// unit tests gets written again.
#[derive(Debug)]
pub struct FakeClock {
    now: Cell<Millis>,
    reads: Cell<u64>,
}

impl FakeClock {
    /// A clock showing `millis`.
    #[must_use]
    pub const fn at(millis: u64) -> Self {
        Self {
            now: Cell::new(Millis::from_millis(millis)),
            reads: Cell::new(0),
        }
    }

    /// A clock showing zero.
    #[must_use]
    pub const fn zero() -> Self {
        Self::at(0)
    }

    /// Move the clock forward. Does not count as a read: the test is moving it,
    /// not reading it.
    pub fn advance(&self, millis: u64) {
        self.now
            .set(self.now.get().saturating_add(Millis::from_millis(millis)));
    }

    /// How often the clock has been read.
    #[must_use]
    pub const fn reads(&self) -> u64 {
        self.reads.get()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Millis {
        self.reads.set(self.reads.get().saturating_add(1));
        self.now.get()
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, FakeClock, Millis};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_fake_clock_moves_only_when_told() -> Fallible {
        let clock = FakeClock::zero();
        assert_eq!(clock.now(), Millis::ZERO);
        clock.advance(1_500);
        assert_eq!(clock.now(), Millis::from_millis(1_500));
        assert_eq!(clock.reads(), 2);
        Ok(())
    }

    #[test]
    fn moving_the_clock_is_not_a_read() -> Fallible {
        let clock = FakeClock::zero();
        clock.advance(42);
        assert_eq!(clock.reads(), 0);
        Ok(())
    }

    #[test]
    fn a_backwards_clock_reads_as_no_time_passed() -> Fallible {
        let start = Millis::from_millis(10_000);
        let now = Millis::from_millis(9_000);
        assert_eq!(now.saturating_sub(start), Millis::ZERO);
        assert!(!start.elapsed_at_least(now, Millis::from_millis(1)));
        Ok(())
    }

    #[test]
    fn elapsed_at_least_is_inclusive() -> Fallible {
        let start = Millis::from_millis(1_000);
        assert!(start.elapsed_at_least(Millis::from_millis(1_500), Millis::from_millis(500)));
        assert!(!start.elapsed_at_least(Millis::from_millis(1_499), Millis::from_millis(500)));
        Ok(())
    }

    #[test]
    fn arithmetic_saturates_in_both_directions() -> Fallible {
        assert_eq!(
            Millis::from_millis(u64::MAX).saturating_add(Millis::from_millis(1)),
            Millis::from_millis(u64::MAX)
        );
        assert_eq!(
            Millis::ZERO.saturating_sub(Millis::from_millis(1)),
            Millis::ZERO
        );
        Ok(())
    }
}
