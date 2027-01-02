//! The guards: tripwires that fail a test which reached something forbidden.
//!
//! Three acts are forbidden in a deterministic test: calling a model, opening a
//! socket, and reading the wall clock. Each has a sanctioned entry point
//! ([`crate::replen_testkit::provider::Provider`], [`crate::replen_testkit::net::Net`],
//! [`crate::replen_testkit::clock::Clock`]) and a guard that watches it.
//!
//! A guard is worth exactly as much as the test that proves it catches
//! something, so `tests/guards.rs` trips each one on purpose. The shape is the
//! same for all three: the act is counted, and `finish` fails when the count is
//! not what the test claimed. `finish` consumes the guard so a test cannot
//! assert and then carry on.

use core::fmt;

use crate::replen_testkit::net::Net;

/// Why a guard failed.
#[derive(Debug, PartialEq, Eq)]
pub enum GuardError {
    /// A guard of this kind is already armed on this thread.
    AlreadyArmed {
        /// Which guard.
        guard: &'static str,
    },
    /// The code under test read a clock.
    ClockRead {
        /// How many reads.
        reads: u64,
    },
    /// The code under test tried to reach the network.
    NetworkAttempt {
        /// What it asked for.
        target: String,
    },
    /// The code under test called the model.
    ModelCall {
        /// How many calls.
        calls: u64,
        /// The first call, as `<method> <model>`.
        first: String,
    },
}

impl fmt::Display for GuardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyArmed { guard } => write!(formatter, "a {guard} guard is already armed"),
            Self::ClockRead { reads } => write!(
                formatter,
                "the code under test read a clock {reads} time(s); a reproducible run reads none"
            ),
            Self::NetworkAttempt { target } => write!(
                formatter,
                "the code under test tried to reach the network: {target}"
            ),
            Self::ModelCall { calls, first } => write!(
                formatter,
                "the code under test called the model {calls} time(s), first {first}"
            ),
        }
    }
}

impl std::error::Error for GuardError {}

/// A guard that fails the test if the code under test reached the network.
///
/// ```no_run
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use replen_base::replen_testkit::NoNetwork;
///
/// let guard = NoNetwork::arm();
/// // ... run the code under test with `guard.net()` as its network handle ...
/// guard.finish()?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct NoNetwork {
    net: Net,
}

impl NoNetwork {
    /// Arm the guard. It holds a [`Net`] with [`crate::replen_testkit::net::Policy::Deny`].
    ///
    /// No exclusivity is needed: the state is per-guard, unlike the clock
    /// guard's thread-local flag.
    #[must_use]
    pub fn arm() -> Self {
        Self { net: Net::deny() }
    }

    /// The handle to give the code under test.
    pub const fn net(&self) -> &Net {
        &self.net
    }

    /// Assert that nothing was asked for.
    ///
    /// # Errors
    ///
    /// [`GuardError::NetworkAttempt`] naming the first target when the handle
    /// was used.
    pub fn finish(self) -> Result<(), GuardError> {
        let attempts = self.net.attempts();
        if attempts == 0 {
            return Ok(());
        }
        Err(GuardError::NetworkAttempt {
            target: self
                .net
                .first_attempt()
                .unwrap_or_else(|| String::from("<unknown>")),
        })
    }
}
