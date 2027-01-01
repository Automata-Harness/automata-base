//! A named deadline, so no wait in this crate is a bare duration.
//!
//! Every blocking wait the supervisor performs has a bound, and the bound has a
//! name: a kernel that is starting, a cell that is running, a drain that is
//! finishing. A `Duration` alone cannot be shared between a caller and a
//! reader loop without one of them subtracting the other's elapsed time, which
//! is how a timeout silently becomes twice what it says. A [`Deadline`] is an
//! instant, so every wait measured against it agrees.
//!
//! There is no `sleep` here and no polling: a deadline is passed to a
//! condition wait (`Receiver::recv_timeout`), which wakes when the condition
//! changes or the deadline passes, whichever comes first.

use std::time::{Duration, Instant};

/// How long a runtime may take to send its `ready` frame.
///
/// A `CPython` 3.14 interpreter is up in tens of milliseconds; thirty seconds is
/// three orders of magnitude above that and still short enough that a wedged
/// interpreter is a typed failure rather than a daemon that never answers.
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a cell may run before the supervisor stops waiting for it.
///
/// Ten minutes: longer than any cell a session runs, short enough that a
/// dropped `done` frame costs one cell rather than a session. A caller that
/// wants a longer cell passes a longer deadline; the deadline is the caller's,
/// not a policy hidden in the supervisor.
pub const DEFAULT_CELL_TIMEOUT: Duration = Duration::from_mins(10);

/// How long a runtime is given to drain after its own `shutdown` request.
///
/// The runtime answers in about a millisecond. The grace is the bound before
/// the process group is killed, and it never decides an assertion: a drain that
/// needed the grace is reported as [`crate::replen_kernel::DrainHow::Killed`], not hidden.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// An instant past which a wait stops waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadline {
    at: Option<Instant>,
}

impl Deadline {
    /// A deadline `limit` from now.
    #[must_use]
    pub fn after(limit: Duration) -> Self {
        Self {
            at: Some(Instant::now() + limit),
        }
    }

    /// A deadline that never expires, for work whose bound belongs to the
    /// operation inside it rather than to the enclosing wait.
    #[must_use]
    pub const fn unbounded() -> Self {
        Self { at: None }
    }

    /// Whether this deadline is absent.
    #[must_use]
    pub const fn is_unbounded(&self) -> bool {
        self.at.is_none()
    }

    /// A deadline at an instant the caller already computed.
    #[must_use]
    pub const fn at(instant: Instant) -> Self {
        Self { at: Some(instant) }
    }

    /// The time left, zero once the deadline has passed.
    ///
    /// Zero rather than `None` because it is what a condition wait wants: a
    /// wait of zero is a poll, which is the correct behaviour for a deadline
    /// that has already passed.
    #[must_use]
    pub fn remaining(&self) -> Duration {
        self.at.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        })
    }

    /// Whether the deadline has passed.
    #[must_use]
    pub fn expired(&self) -> bool {
        self.at.is_some_and(|at| Instant::now() >= at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_past_deadline_is_expired_with_no_time_left() {
        let deadline = Deadline::at(Instant::now());
        assert!(deadline.expired());
        assert_eq!(deadline.remaining(), Duration::ZERO);
    }

    #[test]
    fn an_unbounded_deadline_never_expires() {
        let deadline = Deadline::unbounded();
        assert!(deadline.is_unbounded());
        assert!(!deadline.expired());
        assert_eq!(deadline.remaining(), Duration::MAX);
    }

    #[test]
    fn a_future_deadline_reports_time_left() {
        let deadline = Deadline::after(Duration::from_secs(60));
        assert!(!deadline.expired());
        assert!(deadline.remaining() > Duration::from_secs(50));
        assert!(deadline.remaining() <= Duration::from_secs(60));
    }
}
