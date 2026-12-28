//! The four names that must be spellable without escaping.
//!
//! An action name appears inside a JSON schema handed to a model, a request id
//! keys a recording, an evidence id is cited by a proposal and a tag names a
//! fact. All four are therefore constrained to the same alphabet: a lowercase
//! letter, then lowercase letters, digits, `.`, `_` or `-`. Nothing in that set
//! needs escaping in JSON or in a shell, so a schema built from these names is
//! valid JSON by construction rather than by a quoting routine nobody tests.
//!
//! The rule is also a refusal: an action named `Tool.Read` or `tool read` does
//! not parse. Case and whitespace variants of the same action are how a closed
//! set stops being closed.

use core::fmt;
use core::str::FromStr;

/// The longest name this crate accepts.
pub const MAX_NAME_LEN: usize = 64;

/// Why a name did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    /// The text was empty.
    Empty {
        /// The kind of name that was being parsed.
        what: &'static str,
    },
    /// The text was longer than [`MAX_NAME_LEN`].
    TooLong {
        /// The kind of name that was being parsed.
        what: &'static str,
        /// The length that was offered, in bytes.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The first character was not a lowercase ASCII letter.
    First {
        /// The kind of name that was being parsed.
        what: &'static str,
        /// The offending character.
        found: char,
    },
    /// A character outside the alphabet.
    Character {
        /// The kind of name that was being parsed.
        what: &'static str,
        /// The offending character.
        found: char,
        /// Its position in characters, from zero.
        index: usize,
    },
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NameError::Empty { what } => write!(f, "a {what} cannot be empty"),
            NameError::TooLong { what, len, max } => {
                write!(f, "a {what} is {len} bytes, the limit is {max}")
            }
            NameError::First { what, found } => write!(
                f,
                "a {what} starts with `{found}`, it must start with a lowercase letter"
            ),
            NameError::Character { what, found, index } => write!(
                f,
                "a {what} contains `{found}` at character {index}; \
                 only lowercase letters, digits, `.`, `_` and `-` are allowed"
            ),
        }
    }
}

impl std::error::Error for NameError {}

/// One lowercase letter, then letters, digits, `.`, `_` or `-`.
fn validate(what: &'static str, text: &str) -> Result<(), NameError> {
    if text.is_empty() {
        return Err(NameError::Empty { what });
    }
    if text.len() > MAX_NAME_LEN {
        return Err(NameError::TooLong {
            what,
            len: text.len(),
            max: MAX_NAME_LEN,
        });
    }
    let mut characters = text.chars();
    match characters.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        Some(found) => return Err(NameError::First { what, found }),
        None => return Err(NameError::Empty { what }),
    }
    // Enumerate the whole text so a reported index is the character's position,
    // not its position after the first one.
    for (index, found) in text.chars().enumerate() {
        if index == 0 {
            continue;
        }
        let allowed = found.is_ascii_lowercase()
            || found.is_ascii_digit()
            || matches!(found, '.' | '_' | '-');
        if !allowed {
            return Err(NameError::Character { what, found, index });
        }
    }
    Ok(())
}

macro_rules! name_type {
    ($(#[$meta:meta])* $name:ident, $what:literal) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Parse and validate.
            ///
            /// # Errors
            ///
            /// [`NameError::Empty`] when the text is empty,
            /// [`NameError::TooLong`] when it is longer than [`MAX_NAME_LEN`]
            /// bytes, [`NameError::First`] when the first character is not a
            /// lowercase ASCII letter, and [`NameError::Character`] when a later
            /// character is outside the alphabet.
            pub fn parse(text: impl Into<String>) -> Result<Self, NameError> {
                let text = text.into();
                validate($what, &text)?;
                Ok(Self(text))
            }

            /// The text, borrowed.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = NameError;

            fn from_str(text: &str) -> Result<Self, NameError> {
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

name_type!(
    /// The name of an action, drawn from a request's closed set.
    ///
    /// `tool.read` and `note.write` are action names; `Tool.Read` is not.
    ActionName,
    "action name"
);
name_type!(
    /// A dotted lowercase name: an event kind, or the kind of a decision.
    ///
    /// `tool.requested` names a fact, `tool.select` names a question. The
    /// alphabet is the same, so a tag is safe to embed in a schema.
    Tag,
    "tag"
);
name_type!(
    /// The identifier of a decision request.
    ///
    /// Minted by the caller and never by this crate: there is no clock and no
    /// randomness in a decision path, so an identifier that has to be unique
    /// arrives as an argument. The textual form of any `automata-core` identifier
    /// parses, so `node_...` is a legal request id.
    RequestId,
    "request id"
);
name_type!(
    /// The identifier of one piece of evidence a request offers.
    EvidenceId,
    "evidence id"
);

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn a_well_formed_name_round_trips() -> Result<(), NameError> {
        let name = ActionName::parse("tool.read-2_x")?;
        assert_eq!(name.as_str(), "tool.read-2_x");
        assert_eq!(name.to_string(), "tool.read-2_x");
        assert_eq!("tool.read-2_x".parse::<ActionName>(), Ok(name));
        Ok(())
    }

    #[test]
    fn every_malformed_name_is_a_typed_refusal() {
        assert_eq!(
            ActionName::parse(""),
            Err(NameError::Empty {
                what: "action name"
            })
        );
        assert!(matches!(
            ActionName::parse("Tool.read"),
            Err(NameError::First { found: 'T', .. })
        ));
        assert!(matches!(
            ActionName::parse("tool read"),
            Err(NameError::Character {
                found: ' ',
                index: 4,
                ..
            })
        ));
        assert!(
            ActionName::parse("tool.").is_ok(),
            "a trailing dot is inside the alphabet"
        );
        assert!(matches!(
            ActionName::parse("1tool"),
            Err(NameError::First { found: '1', .. })
        ));
        let long = "a".repeat(MAX_NAME_LEN + 1);
        assert!(matches!(
            Tag::parse(long),
            Err(NameError::TooLong {
                len: 65,
                max: 64,
                ..
            })
        ));
    }

    #[test]
    fn a_name_deserialises_only_through_its_validation() {
        let good = EvidenceId::deserialize(serde::de::value::StrDeserializer::<
            serde::de::value::Error,
        >::new("ev-1"));
        assert_eq!(
            good.map(|id| id.as_str().to_owned()),
            Ok(String::from("ev-1"))
        );
        let bad = EvidenceId::deserialize(serde::de::value::StrDeserializer::<
            serde::de::value::Error,
        >::new("Ev 1"));
        assert!(bad.is_err(), "an invalid evidence id must not deserialise");
    }
}
