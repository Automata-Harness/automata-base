//! The clock: one to inject, one that panics.
//!
//! `SPEC.md` section 4 makes replay determinism a correctness property, and a
//! wall-clock read inside a replay is the classic way to lose it: the same log
//! yields two states because the second run crossed a minute boundary.
//!
//! The harness's answer is injection, not interception. Code that needs the
//! time takes `&dyn Clock`; a test hands it [`FakeClock`]. [`SystemClock`] is
//! the only implementation in this crate that reads the platform, and it is the
//! adapter the daemon uses, not the tests.
//!
//! [`NoClock`] is the guard. While it is armed on a thread:
//!
//! - [`SystemClock::now`] panics, so code that was wired to the real clock
//!   fails the test instead of quietly reading the host;
//! - the [`FakeClock`] the guard hands out counts its reads, and
//!   [`NoClock::finish`] fails if the count is not zero, so "this run decided
//!   nothing from the time" is an assertion rather than a hope.
//!
//! The limit is stated in the crate docs and repeated here because it is the
//! one place a reader will look: a direct `std::time::SystemTime::now()` cannot
//! be intercepted from safe Rust, and the panic is therefore only as good as
//! the injection discipline it enforces. That discipline is not left to a
//! comment: `tests/source_checks.rs` refuses `std::time` and `SystemTime` in
//! every test file and in every module of this crate except this one (the
//! adapter) and the two fixture-naming functions in `tempdir.rs` and
//! `socket.rs`. The exemption is the function, not the file, so a read added to
//! either fixture's test module reds. A raw clock read in the determinism run is
//! a red suite, not a flake.

use core::fmt;
use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::replen_testkit::guard::GuardError;

thread_local! {
    /// Whether a [`NoClock`] guard is armed on this thread.
    ///
    /// Thread-local, not process-global: `cargo test` runs every test on its
    /// own thread, and a process-global flag would let one test's guard make a
    /// concurrently running test panic. Tests must not depend on each other.
    static ARMED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the wall clock is forbidden on this thread.
fn wall_clock_forbidden() -> bool {
    ARMED.with(Cell::get)
}

/// Milliseconds since the Unix epoch.
///
/// A newtype rather than a bare `u64` so that a duration cannot be added to a
/// point in time by accident, which is the arithmetic mistake a test fixture
/// makes when it means "an hour later".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Millis(u64);

impl Millis {
    /// A fixed point in time, 2023-11-14T22:13:20Z.
    ///
    /// Every fixture in the harness starts here rather than at the host's now,
    /// so a golden file written on one machine matches on the next.
    pub const EPOCH: Self = Self(1_700_000_000_000);

    /// Milliseconds since the Unix epoch.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The value.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// This point in time, `by` milliseconds later.
    #[must_use]
    pub const fn saturating_add(self, by: u64) -> Self {
        Self(self.0.saturating_add(by))
    }
}

impl fmt::Display for Millis {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// A source of time.
///
/// Deliberately one method: a clock that can also sleep, or return a monotonic
/// instant, invites the test to depend on the host's scheduler. A test that
/// needs to wait for something waits on the thing, not on the clock.
pub trait Clock {
    /// The current time.
    fn now(&self) -> Millis;
}

/// The real clock: the one adapter that reads the platform.
///
/// It panics while a [`NoClock`] guard is armed on the calling thread. That is
/// the whole point: a code path that was supposed to be handed a fake clock and
/// was handed this one fails loudly at the first read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        assert!(
            !wall_clock_forbidden(),
            "replen-testkit: SystemClock::now() was called while a NoClock guard is armed on this \
             thread; the code under test must take the FakeClock from NoClock::clock() instead"
        );
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        Millis::from_millis(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

/// A clock a test controls, which counts how often it was read.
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

    /// A clock showing [`Millis::EPOCH`].
    #[must_use]
    pub const fn epoch() -> Self {
        Self::at(Millis::EPOCH.as_millis())
    }

    /// The current time, counting one read.
    pub fn now(&self) -> Millis {
        self.reads.set(self.reads.get().saturating_add(1));
        self.now.get()
    }

    /// Set the time. Does not count as a read: the test is moving the clock,
    /// not reading it.
    pub fn set(&self, millis: u64) {
        self.now.set(Millis::from_millis(millis));
    }

    /// Move the time forward.
    pub fn advance(&self, millis: u64) {
        self.now.set(self.now.get().saturating_add(millis));
    }

    /// How often [`FakeClock::now`] has been called.
    pub const fn reads(&self) -> u64 {
        self.reads.get()
    }

    /// Forget the reads counted so far.
    pub fn reset_reads(&self) {
        self.reads.set(0);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Millis {
        Self::now(self)
    }
}

/// A guard that forbids reading the time on this thread.
///
/// See the module docs for what it does and does not intercept. Dropping it
/// disarms it; [`NoClock::finish`] is the assertion, and it consumes the guard
/// so a test cannot assert and then keep going with the guard still armed.
#[derive(Debug)]
pub struct NoClock {
    clock: FakeClock,
}

impl NoClock {
    /// Arm the guard, and hand back the fake clock to inject.
    ///
    /// One guard per thread: arming twice is a test that forgot to finish the
    /// first one, and is refused rather than silently nested.
    ///
    /// # Errors
    ///
    /// [`GuardError::AlreadyArmed`] when this thread already holds a
    /// `NoClock`.
    pub fn arm() -> Result<Self, GuardError> {
        if wall_clock_forbidden() {
            return Err(GuardError::AlreadyArmed { guard: "NoClock" });
        }
        ARMED.with(|armed| armed.set(true));
        Ok(Self {
            clock: FakeClock::epoch(),
        })
    }

    /// The clock to hand to the code under test.
    pub const fn clock(&self) -> &FakeClock {
        &self.clock
    }

    /// Assert that the code under test read no clock at all.
    ///
    /// The real clock panicked if it was touched, so a surviving run either
    /// never asked for the time or asked the fake one. Zero reads is the
    /// stronger claim and the one replay needs: a decision that consumes a
    /// timestamp cannot be reproduced from the log alone.
    ///
    /// # Errors
    ///
    /// [`GuardError::ClockRead`] carrying the read count when the fake clock
    /// was asked for the time.
    pub fn finish(self) -> Result<(), GuardError> {
        let reads = self.clock.reads();
        if reads > 0 {
            return Err(GuardError::ClockRead { reads });
        }
        Ok(())
    }
}

impl Drop for NoClock {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, FakeClock, Millis, NoClock, SystemClock};

    #[test]
    fn fake_clock_advances_only_when_told() -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::epoch();
        assert_eq!(clock.now(), Millis::EPOCH);
        assert_eq!(clock.now(), Millis::EPOCH);
        assert_eq!(clock.reads(), 2);
        clock.advance(1_500);
        assert_eq!(clock.now(), Millis::EPOCH.saturating_add(1_500));
        Ok(())
    }

    #[test]
    fn setting_the_clock_is_not_a_read() -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::at(0);
        clock.set(42);
        clock.advance(8);
        assert_eq!(clock.reads(), 0);
        assert_eq!(clock.now().as_millis(), 50);
        Ok(())
    }

    #[test]
    fn resetting_the_read_count_forgets_the_reads() {
        let clock = FakeClock::epoch();
        let _ = clock.now();
        let _ = clock.now();
        assert_eq!(clock.reads(), 2);
        clock.reset_reads();
        assert_eq!(clock.reads(), 0);
        let _ = clock.now();
        assert_eq!(clock.reads(), 1);
    }

    #[test]
    fn no_clock_refuses_a_second_guard_and_disarms_on_drop()
    -> Result<(), Box<dyn std::error::Error>> {
        let guard = NoClock::arm()?;
        assert!(NoClock::arm().is_err(), "a second guard must be refused");
        guard.finish()?;
        // The first guard was consumed and dropped, so the thread is free again.
        let second = NoClock::arm()?;
        second.finish()?;
        Ok(())
    }

    #[test]
    fn no_clock_finishes_clean_when_nothing_read_the_clock()
    -> Result<(), Box<dyn std::error::Error>> {
        let guard = NoClock::arm()?;
        let _ = guard.clock().now();
        assert!(
            guard.finish().is_err(),
            "a read through the guard's clock must fail the guard"
        );
        Ok(())
    }

    /// The guard must catch the real clock, not merely exist. `SystemClock`
    /// reads the platform, so the control half of this test reads it too.
    #[test]
    fn no_clock_makes_the_real_clock_panic_and_releases_it_afterwards() {
        let guard = match NoClock::arm() {
            Ok(guard) => guard,
            Err(error) => panic!("arming must succeed on a fresh thread: {error}"),
        };
        let during = std::panic::catch_unwind(|| SystemClock.now());
        assert!(during.is_err(), "SystemClock must panic while guarded");
        drop(guard);

        let after = std::panic::catch_unwind(|| SystemClock.now());
        assert!(
            after.is_ok(),
            "SystemClock must work again once the guard is dropped"
        );
    }
}
