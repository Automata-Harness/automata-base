//! Fixed identifiers and timestamps, so a golden file is the same on every
//! machine.
//!
//! A fixture that mints an identifier with `generate` produces a different log
//! on every run, which makes a golden comparison impossible and hides the drift
//! the comparison exists to catch. Everything here is derived from a small
//! integer: `session(0)` is the same `SessionId` today and in a year, and two
//! fixtures that both use `session(0)` mean the same session.
//!
//! These are the testkit's own helpers. `crates/replen-store/tests/common/mod.rs`
//! has a private set with the same idea, written before this crate existed; it
//! is merged, its tests are its own, and this module does not copy it. A later
//! item could point that suite at this one and delete the copy -- see the F0.7
//! report.
//!
//! The identifiers are parsed rather than generated, so a fixture exercises the
//! same parse path production does. Every function returns a `Result`: this is
//! a library, and a library that panics on a bad fixture is a library that
//! fails a test with a stack trace instead of a message.

use crate::replen_core::version::{PROTOCOL, SCHEMA};
use crate::replen_core::{IdError, ItemId, NodeId, PlanId, RunId, SessionId};

/// The first fixture timestamp: 2023-11-14T22:13:20Z.
pub const BASE_MILLIS: u64 = 1_700_000_000_000;

/// Fixture timestamp `n`: [`BASE_MILLIS`] plus `n` milliseconds.
///
/// `ts(0)` is the base, `ts(1)` is one millisecond later, and the order of the
/// arguments is the order of the timestamps.
#[must_use]
pub const fn ts(n: u64) -> u64 {
    BASE_MILLIS.saturating_add(n)
}

/// A fixed session identifier.
///
/// # Errors
///
/// No call reports [`IdError`]: the fixture body is a valid identifier, so the
/// error type is only the parser's signature and is never returned.
pub fn session(n: usize) -> Result<SessionId, IdError> {
    SessionId::parse(&format!("sess_{}", body(n)))
}

/// A fixed run identifier.
///
/// # Errors
///
/// No call reports [`IdError`]: the fixture body is a valid identifier, so the
/// error type is only the parser's signature and is never returned.
pub fn run(n: usize) -> Result<RunId, IdError> {
    RunId::parse(&format!("run_{}", body(n)))
}

/// A fixed plan identifier.
///
/// # Errors
///
/// No call reports [`IdError`]: the fixture body is a valid identifier, so the
/// error type is only the parser's signature and is never returned.
pub fn plan(n: usize) -> Result<PlanId, IdError> {
    PlanId::parse(&format!("plan_{}", body(n)))
}

/// A fixed plan item identifier.
///
/// # Errors
///
/// No call reports [`IdError`]: the fixture body is a valid identifier, so the
/// error type is only the parser's signature and is never returned.
pub fn node(n: usize) -> Result<NodeId, IdError> {
    NodeId::parse(&format!("node_{}", body(n)))
}

/// A fixed item identifier, for a work item on the board.
///
/// # Errors
///
/// No call reports [`IdError`]: the fixture body is a valid identifier, so the
/// error type is only the parser's signature and is never returned.
pub fn item(n: usize) -> Result<ItemId, IdError> {
    ItemId::parse(&format!("item_{}", body(n)))
}

/// The protocol version this fixture was written against.
#[must_use]
pub const fn protocol() -> crate::replen_core::Version {
    PROTOCOL
}

/// The schema version this fixture was written against.
#[must_use]
pub const fn schema() -> crate::replen_core::Version {
    SCHEMA
}

/// A 26-character Crockford base32 body, right aligned.
///
/// `n` is taken modulo the alphabet length, so the body stays valid for any
/// `usize` and `node(32)` is a legal identifier rather than an error.
fn body(n: usize) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut text = String::from("0000000000000000000000000");
    text.push(char::from(ALPHABET[n % ALPHABET.len()]));
    text
}

#[cfg(test)]
mod tests {
    use super::{BASE_MILLIS, body, item, node, plan, run, session, ts};

    #[test]
    fn the_same_n_is_the_same_identifier() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(session(3)?, session(3)?);
        assert_ne!(session(3)?, session(4)?);
        assert_eq!(run(0)?, run(0)?);
        assert_eq!(plan(1)?, plan(1)?);
        assert_eq!(node(2)?, node(2)?);
        assert_eq!(item(5)?, item(5)?);
        Ok(())
    }

    #[test]
    fn identifiers_round_trip_through_text() -> Result<(), Box<dyn std::error::Error>> {
        let text = session(7)?.to_string();
        assert_eq!(crate::replen_core::SessionId::parse(&text)?, session(7)?);
        Ok(())
    }

    #[test]
    fn the_body_is_always_26_characters() {
        for n in [0, 1, 31, 32, 33, 1_000] {
            assert_eq!(body(n).len(), 26, "n = {n}");
        }
        assert_eq!(body(0), "00000000000000000000000000");
        assert_eq!(body(1), "00000000000000000000000001");
    }

    #[test]
    fn timestamps_are_ordered_and_fixed() {
        assert_eq!(ts(0), BASE_MILLIS);
        assert_eq!(ts(1), BASE_MILLIS + 1);
        assert!(ts(1) < ts(2));
        assert_eq!(ts(u64::MAX), u64::MAX, "saturating, not wrapping");
    }
}
