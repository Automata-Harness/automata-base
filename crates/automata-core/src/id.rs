//! Prefixed, ordered identifiers.
//!
//! Every identifier in the harness is a 128-bit value rendered as
//! `<prefix>_<26 Crockford base32 symbols>`. The value is 48 bits of
//! millisecond timestamp followed by 80 bits of tail, so the fixed-width
//! encoding sorts in the same order as the number, and the number sorts in
//! creation order.
//!
//! The generator is standard-library only, in the spirit of a ULID: the clock
//! in milliseconds, a 32-bit per-process nonce, and a 48-bit counter. Two
//! identifiers minted in the same millisecond by the same process differ in
//! the counter and therefore sort in the order they were minted; two processes
//! differ in the nonce. The nonce comes from `RandomState`, the seeded hasher
//! the standard library already owns, and it is mixed with the process id.
//!
//! This is deliberately not a cryptographic identifier. Nothing here is a
//! secret or an unguessable capability: the identifiers exist to be stable,
//! ordered, readable and short enough to type. A capability that must be
//! unguessable is a random token, not an identifier, and does not live here.

use core::fmt;
use core::str::FromStr;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Number of bytes in the encoded part, after the prefix and underscore.
pub const ENCODED_LEN: usize = 26;

/// Crockford base32, lowercase: no `i`, `l`, `o` or `u`, so an identifier read
/// aloud or copied by hand does not confuse them with digits.
const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

const TIMESTAMP_BITS: u32 = 48;
const TAIL_BITS: u32 = 80;
const TIMESTAMP_MASK: u128 = (1u128 << TIMESTAMP_BITS) - 1;
const COUNTER_MASK: u64 = (1u64 << 48) - 1;

/// The monotonic part of the tail. Relaxed is enough: the value is only ever
/// compared for uniqueness, and each `fetch_add` is atomic on its own.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The per-process part of the tail, computed once.
static NONCE: OnceLock<u32> = OnceLock::new();

/// The 128-bit value behind every identifier.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Raw(u128);

/// Milliseconds in an elapsed duration, saturated past the `u64` ceiling.
///
/// The clock cannot reach the ceiling before the identifier's 48-bit timestamp
/// has wrapped anyway; saturation is the checked answer, and a wrap here would
/// be a silent lie about the time.
fn elapsed_millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

impl Raw {
    /// Mint a value that sorts after every value minted before it.
    fn generate() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, elapsed_millis);
        let timestamp = u128::from(millis) & TIMESTAMP_MASK;
        let counter = u128::from(COUNTER.fetch_add(1, Ordering::Relaxed) & COUNTER_MASK);
        let tail = (u128::from(nonce()) << 48) | counter;
        Self((timestamp << TAIL_BITS) | tail)
    }

    /// Milliseconds since the Unix epoch.
    const fn timestamp_millis(self) -> u64 {
        (self.0 >> TAIL_BITS) as u64
    }

    /// Split `<prefix>_<encoded>` and decode the encoded half.
    ///
    /// The prefix is matched case-insensitively: an identifier that was
    /// uppercased by a copy-paste or a shell still parses.
    fn parse_prefixed(text: &str, prefix: &'static str) -> Result<Self, IdError> {
        let head = text.get(..prefix.len());
        let separator = text.as_bytes().get(prefix.len());
        match (head, separator) {
            (Some(head), Some(b'_')) if head.eq_ignore_ascii_case(prefix) => {}
            _ => {
                return Err(IdError::MissingPrefix {
                    expected: prefix,
                    input: text.to_owned(),
                });
            }
        }
        let encoded = text.get(prefix.len() + 1..).unwrap_or("");
        if encoded.len() != ENCODED_LEN {
            return Err(IdError::Length {
                expected: ENCODED_LEN,
                found: encoded.len(),
            });
        }
        Ok(Self(decode(encoded.as_bytes())?))
    }

    /// Write the encoded half, without prefix.
    fn write_encoded(self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let encoded = encode(self.0);
        // The alphabet is ASCII, so this cannot fail; a formatter has no
        // error channel for "impossible", so map it to the only one it has.
        let text = core::str::from_utf8(&encoded).map_err(|_| fmt::Error)?;
        f.write_str(text)
    }
}

/// The per-process nonce: random per process, stable within it.
fn nonce() -> u32 {
    *NONCE.get_or_init(|| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        // The high half is the seeded part; the low half is stable noise.
        (hasher.finish() >> 32) as u32
    })
}

/// Fixed-width Crockford base32, most significant character first.
const fn encode(value: u128) -> [u8; ENCODED_LEN] {
    let mut out = [b'0'; ENCODED_LEN];
    let mut rest = value;
    let mut index = ENCODED_LEN;
    while index > 0 {
        index -= 1;
        out[index] = ALPHABET[(rest & 0x1f) as usize];
        rest >>= 5;
    }
    out
}

/// Decode the encoded half, rejecting anything that is not 128 bits.
fn decode(text: &[u8]) -> Result<u128, IdError> {
    let mut value: u128 = 0;
    for (index, byte) in text.iter().enumerate() {
        let digit = digit_value(*byte).ok_or_else(|| IdError::Character {
            character: char::from(*byte),
            index,
        })?;
        value = value
            .checked_mul(32)
            .and_then(|shifted| shifted.checked_add(u128::from(digit)))
            .ok_or(IdError::Overflow)?;
    }
    Ok(value)
}

/// One character of the alphabet, accepting the uppercase form and the two
/// Crockford aliases so a transcribed identifier still parses.
fn digit_value(byte: u8) -> Option<u8> {
    let lower = byte.to_ascii_lowercase();
    match lower {
        b'i' | b'l' => Some(1),
        b'o' => Some(0),
        _ => ALPHABET
            .iter()
            .position(|candidate| *candidate == lower)
            .and_then(|index| u8::try_from(index).ok()),
    }
}

/// Why a textual identifier did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdError {
    /// The text does not start with `<prefix>_`.
    MissingPrefix {
        /// The prefix the type demands.
        expected: &'static str,
        /// The text that was offered.
        input: String,
    },
    /// The encoded half is not exactly [`ENCODED_LEN`] bytes.
    Length {
        /// The length demanded.
        expected: usize,
        /// The length found.
        found: usize,
    },
    /// A byte outside the alphabet.
    Character {
        /// The offending character.
        character: char,
        /// Its position in the encoded half.
        index: usize,
    },
    /// More than 128 bits of value.
    Overflow,
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPrefix { expected, input } => {
                write!(f, "identifier `{input}` does not start with `{expected}_`")
            }
            Self::Length { expected, found } => {
                write!(f, "identifier body is {found} bytes, expected {expected}")
            }
            Self::Character { character, index } => {
                write!(f, "`{character}` at body index {index} is not base32")
            }
            Self::Overflow => f.write_str("identifier body encodes more than 128 bits"),
        }
    }
}

impl std::error::Error for IdError {}

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Raw);

        impl $name {
            /// The display prefix, without the trailing underscore.
            pub const PREFIX: &'static str = $prefix;

            /// Mint an identifier that sorts after every one minted before it.
            #[must_use]
            pub fn generate() -> Self {
                Self(Raw::generate())
            }

            /// Parse the textual form, prefix included.
            ///
            /// # Errors
            ///
            /// [`IdError::MissingPrefix`] when the text does not begin with this
            /// type's prefix (matched case-insensitively) followed by `_`,
            /// [`IdError::Length`] when the encoded half is not
            /// [`ENCODED_LEN`] bytes long, [`IdError::Character`] when a body
            /// byte is outside the alphabet, and [`IdError::Overflow`] when the
            /// body encodes more than 128 bits.
            pub fn parse(text: &str) -> Result<Self, IdError> {
                Ok(Self(Raw::parse_prefixed(text, $prefix)?))
            }

            /// Milliseconds since the Unix epoch: the ordered part.
            #[must_use]
            pub const fn timestamp_millis(self) -> u64 {
                self.0.timestamp_millis()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str($prefix)?;
                f.write_str("_")?;
                self.0.write_encoded(f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }

        impl FromStr for $name {
            type Err = IdError;

            fn from_str(text: &str) -> Result<Self, IdError> {
                Self::parse(text)
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let text = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(
                    deserializer,
                )?;
                Self::parse(text.as_ref()).map_err(serde::de::Error::custom)
            }
        }
    };
}

id_type!(
    /// A session: one conversation, its event log and its artifacts.
    SessionId,
    "sess"
);
id_type!(
    /// A work item on the board.
    ItemId,
    "item"
);
id_type!(
    /// A plan: the ordered graph of items for one milestone.
    PlanId,
    "plan"
);
id_type!(
    /// An agent run: one turn loop from a start event to a terminal event.
    RunId,
    "run"
);
id_type!(
    /// A node of a plan graph.
    NodeId,
    "node"
);
id_type!(
    /// A skill, identified by its manifest.
    SkillId,
    "skill"
);
id_type!(
    /// An addon, identified by its component manifest.
    AddonId,
    "addon"
);
id_type!(
    /// One event of the append-only log.
    EventId,
    "evt"
);

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn every_prefix_is_distinct_and_displayed() {
        let rendered = [
            SessionId::generate().to_string(),
            ItemId::generate().to_string(),
            PlanId::generate().to_string(),
            RunId::generate().to_string(),
            NodeId::generate().to_string(),
            SkillId::generate().to_string(),
            AddonId::generate().to_string(),
            EventId::generate().to_string(),
        ];
        let prefixes = [
            "sess_", "item_", "plan_", "run_", "node_", "skill_", "addon_", "evt_",
        ];
        for (text, prefix) in rendered.iter().zip(prefixes) {
            assert!(
                text.starts_with(prefix),
                "{text} does not start with {prefix}"
            );
            assert_eq!(text.len(), prefix.len() + ENCODED_LEN);
        }
    }

    #[test]
    fn identifiers_round_trip_through_text() -> Result<(), IdError> {
        let minted = SessionId::generate();
        let parsed = SessionId::parse(&minted.to_string())?;
        assert_eq!(parsed, minted);
        let from_str: SessionId = minted.to_string().parse()?;
        assert_eq!(from_str, minted);
        Ok(())
    }

    #[test]
    fn generated_identifiers_are_ordered() {
        let first = RunId::generate();
        let second = RunId::generate();
        let third = RunId::generate();
        assert!(first < second, "{first} should sort before {second}");
        assert!(second < third, "{second} should sort before {third}");
        // The textual form is the numeric form: ordering survives a round trip.
        assert!(first.to_string() < second.to_string());
    }

    #[test]
    fn timestamp_is_the_ordered_part() {
        let minted = ItemId::generate();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, elapsed_millis);
        assert!(minted.timestamp_millis() <= now);
        assert!(minted.timestamp_millis() + 1_000 >= now);
    }

    #[test]
    fn a_clock_past_the_u64_ceiling_saturates_instead_of_wrapping() {
        // `u64::MAX` milliseconds is about 584 million years; the value cannot
        // occur, and the conversion still must not truncate if it did.
        let elapsed = Duration::from_millis(u64::MAX) + Duration::from_millis(1);
        assert_eq!(elapsed_millis(elapsed), u64::MAX);
    }

    #[test]
    fn wrong_prefix_is_a_typed_refusal() {
        let text = SessionId::generate().to_string();
        let error = ItemId::parse(&text).err();
        assert!(
            matches!(
                error,
                Some(IdError::MissingPrefix {
                    expected: "item",
                    ..
                })
            ),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn wrong_length_and_bad_character_are_typed_refusals() {
        let short = PlanId::parse("plan_0123");
        assert!(
            matches!(
                short,
                Err(IdError::Length {
                    expected: ENCODED_LEN,
                    found: 4
                })
            ),
            "unexpected: {short:?}"
        );
        let mut text = NodeId::generate().to_string();
        text.replace_range(5..6, "!");
        let bad = NodeId::parse(&text);
        assert!(
            matches!(
                bad,
                Err(IdError::Character {
                    character: '!',
                    index: 0
                })
            ),
            "unexpected: {bad:?}"
        );
    }

    #[test]
    fn aliases_parse_to_the_same_value() {
        let minted = EventId::generate();
        let text = minted.to_string();
        let upper = text.to_uppercase();
        assert_eq!(EventId::parse(&upper), Ok(minted));
    }

    #[test]
    fn deserializes_from_its_textual_form() -> Result<(), serde::de::value::Error> {
        let minted = SkillId::generate();
        let text = minted.to_string();
        let deserializer = serde::de::value::StrDeserializer::new(&text);
        let parsed = SkillId::deserialize(deserializer)?;
        assert_eq!(parsed, minted);
        Ok(())
    }

    #[test]
    fn deserializing_a_bad_identifier_is_a_deserialization_error() {
        let deserializer: serde::de::value::StrDeserializer<'_, serde::de::value::Error> =
            serde::de::value::StrDeserializer::new("skill_notbase32");
        let parsed = SkillId::deserialize(deserializer);
        assert!(parsed.is_err());
    }
}
