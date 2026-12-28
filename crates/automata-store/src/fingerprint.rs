//! The projection fingerprint: one number for "same log, same state".
//!
//! The determinism claim is testable only if two states can be compared. The
//! comparison has two layers, and both are used:
//!
//! - [`Canonical`] renders a projection to text. Every map in a projection is a
//!   [`BTreeMap`](std::collections::BTreeMap), so the rendering is sorted by key
//!   and two states that are equal render to the same bytes. This is the ground
//!   truth: the determinism test compares the full text, so a hash collision
//!   cannot make a false claim true.
//! - [`Fingerprint`] hashes that text, so a caller can compare and log a state
//!   without holding two of them in memory.
//!
//! The hash is FNV-1a, 64 bits. It is a fingerprint, not a cryptographic
//! digest: it exists to make two renderings cheap to compare, not to resist
//! anyone choosing an input. Nothing in the harness makes a security decision
//! from it.

use core::fmt;
use std::fmt::Write as _;

/// A value that renders to a canonical, order-independent text form.
pub trait Canonical {
    /// Append this value's canonical rendering to `out`.
    fn write_canonical(&self, out: &mut String);

    /// The canonical rendering, as one string.
    #[must_use]
    fn canonical_text(&self) -> String {
        let mut out = String::new();
        self.write_canonical(&mut out);
        out
    }
}

/// A 64-bit fingerprint of a canonical rendering.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Fingerprint(u64);

impl Fingerprint {
    /// Fingerprint a canonical rendering.
    #[must_use]
    pub fn of(text: &str) -> Self {
        Fingerprint(fnv1a64(text.as_bytes()))
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }

    /// The value as sixteen lowercase hex digits, which is how it is logged.
    #[must_use]
    pub fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// FNV-1a, 64 bits, over bytes.
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Render a string as a quoted, escaped token.
///
/// A canonical line is a sequence of `key=value` pairs, so a value that
/// contained a space or a newline could forge a line. Quoting through the
/// event codec's string writer is the cheapest way to make that impossible:
/// one escaping rule in the workspace, not two.
#[must_use]
pub fn quote(text: &str) -> String {
    automata_events::Json::text(text).to_text()
}

/// Append `value` as a decimal, ignoring the write result.
///
/// Writing to a `String` cannot fail; the `Result` is part of the `Write`
/// trait, not of this call.
pub fn push_number(out: &mut String, value: impl fmt::Display) {
    let _ = write!(out, "{value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_matches_its_published_vectors() {
        // The FNV specification's own test vectors.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn a_fingerprint_is_printed_as_sixteen_hex_digits() {
        let fingerprint = Fingerprint::of("hello");
        assert_eq!(fingerprint.hex().len(), 16);
        assert_eq!(fingerprint.to_string(), fingerprint.hex());
        assert!(fingerprint.hex().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn different_text_fingerprints_differently() {
        assert_ne!(Fingerprint::of("a"), Fingerprint::of("b"));
        assert_eq!(Fingerprint::of("a"), Fingerprint::of("a"));
    }

    #[test]
    fn a_value_cannot_forge_a_canonical_line() {
        let quoted = quote("a b=c\nd");
        assert_eq!(quoted, "\"a b=c\\nd\"");
        assert!(!quoted.contains('\n'));
    }
}
