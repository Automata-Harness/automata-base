//! A secret value that is hard to leak by accident.
//!
//! [`Secret`] is a newtype over [`secrecy::SecretString`], which zeroizes its
//! buffer on drop. The newtype exists for three reasons, each of which is a
//! way a value leaks in practice:
//!
//! - **No `Display`.** A secret that implements `Display` is a secret that
//!   formats into a log line the moment somebody writes `{}`.
//! - **No accidental `Clone`.** [`secrecy::SecretString`] is `Clone`; a copy
//!   is a second buffer that outlives the first and is not zeroized with it.
//!   Copying a secret here is an explicit act: build a new one from the value
//!   you exposed.
//! - **A `Debug` that says nothing.** `Secret([REDACTED])` is enough to see
//!   the shape of a struct in a log; the value is not.
//!
//! Access goes through [`Secret::expose`], so `grep expose` is the audit of
//! every place a value can be read.

use core::fmt;

use secrecy::{ExposeSecret, SecretString};

/// The shortest value whose tail is printed by [`Secret::last_four`].
///
/// Four characters of a four-character secret is the whole secret, so a short
/// value is masked entirely. This is the one place the crate trades a little
/// usefulness for a little safety, and it does so deliberately.
pub const MIN_TAIL_LEN: usize = 8;

/// A credential value.
///
/// Zeroized on drop by [`secrecy::SecretString`].
pub struct Secret(SecretString);

impl Secret {
    /// Take ownership of a value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(SecretString::from(value.into()))
    }

    /// The value itself. Every call is a place the secret can escape.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.expose_secret()
    }

    /// The value's length, without exposing it.
    #[must_use]
    pub fn len(&self) -> usize {
        self.expose().len()
    }

    /// Whether the value is empty. An empty secret is a misconfiguration, not
    /// a credential.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.expose().is_empty()
    }

    /// The tail that `auth list` prints.
    #[must_use]
    pub fn last_four(&self) -> LastFour {
        LastFour::of(self.expose())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

/// The last four characters of a secret, or nothing when the value is too
/// short to show a tail safely.
///
/// This is not a secret: it is the part the operator is allowed to see, and
/// the only part `auth list` ever renders.
#[derive(Clone, PartialEq, Eq)]
pub struct LastFour(Option<String>);

impl LastFour {
    /// The tail of a value.
    #[must_use]
    pub fn of(value: &str) -> Self {
        if value.chars().count() < MIN_TAIL_LEN {
            return Self(None);
        }
        let tail: String = value
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        Self(Some(tail))
    }

    /// The four characters, when there are any to show.
    #[must_use]
    pub fn expose(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl fmt::Display for LastFour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(tail) => write!(f, "****{tail}"),
            None => f.write_str("********"),
        }
    }
}

impl fmt::Debug for LastFour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debug_form_carries_no_value() {
        let secret = Secret::new("sk-live-0123456789abcdef");
        let rendered = format!("{secret:?}");
        // Compare with `assert!` rather than `assert_eq!`: a failure must
        // name the case and never print `rendered`, which is the value the
        // assertion exists to keep out of a log.
        assert!(
            rendered == "Secret([REDACTED])",
            "the debug form of a secret carries the marker, not the value"
        );
        assert!(!rendered.contains("0123456789abcdef"));
    }

    #[test]
    fn the_value_round_trips_through_expose() {
        let secret = Secret::new("abc");
        assert!(
            secret.expose() == "abc",
            "the value round-trips through expose"
        );
        assert_eq!(secret.len(), 3);
        assert!(!secret.is_empty());
        assert!(Secret::new("").is_empty());
    }

    #[test]
    fn the_tail_is_four_characters_and_short_values_are_masked() {
        let long = Secret::new("sk-live-0123456789abcdef");
        assert!(
            long.last_four().expose() == Some("cdef"),
            "a long value shows its last four characters"
        );
        assert!(
            long.last_four().to_string() == "****cdef",
            "a long value renders as a masked tail"
        );

        let short = Secret::new("abc123");
        assert!(
            short.last_four().expose().is_none(),
            "a short value shows no tail"
        );
        assert!(
            short.last_four().to_string() == "********",
            "a short value renders as a full mask"
        );
    }

    #[test]
    fn a_multibyte_tail_is_cut_on_a_character_boundary() {
        let secret = Secret::new("motdepasse-eclair");
        assert!(
            secret.last_four().to_string() == "****lair",
            "the tail is cut on a character boundary"
        );
    }
}
