//! A language name, validated by shape.
//!
//! The registry answers "which projects declare Rust", and the answer must be
//! comparable, so a name is canonicalised once, here, and every later question
//! is an equality test. Two decisions are behind the shape:
//!
//! - **Open, not closed.** Which languages the build can parse is
//!   `replen-extract`'s question (K3.4). A closed set here would be a second copy
//!   of that answer, and a copy that goes stale in the direction that hurts: it
//!   would refuse a language the extractor supports, in the manifest, before
//!   anything could say why. This crate validates the *shape*; the extractor
//!   validates *support* and reports an unsupported language as its own typed
//!   notice. Two layers, two questions, and neither enumerates the other's
//!   vocabulary. The same split, for the same reason, is what
//!   `crate::replen_config::Backend` does with tool backend names.
//! - **Case is folded.** A language name is a vocabulary word, not an
//!   identity, so `Rust`, `rust` and `RUST` are one language and a project
//!   that declares two of them declares it once. This is the opposite of
//!   [`ProjectId`](crate::replen_workspace::ProjectId), deliberately: an id is an identity, and
//!   an identity that silently changes spelling is not one.
//!
//! The accepted shape is: at most [`MAX_LEN`] characters, ASCII, starting with
//! a letter, then letters, digits, `+`, `#`, `-` or `_`. That covers `rust`,
//! `python`, `c++`, `c#`, `f#`, `objective-c` and `sql`, and refuses `"not a
//! language"`, `""`, `"日本語"` and `"rust!"`.

use core::fmt;
use core::str::FromStr;

/// The longest name accepted, in characters.
pub const MAX_LEN: usize = 32;

/// A language a project declares, in its canonical lowercase form.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Language(String);

impl Language {
    /// Validate a name and put it in canonical form.
    ///
    /// # Errors
    ///
    /// Returns [`LanguageError`] naming the first thing about the name that
    /// cannot be a language name: it is empty, too long, not ASCII, does not
    /// start with a letter, or carries a character outside the allowed set.
    pub fn new(name: impl Into<String>) -> Result<Self, LanguageError> {
        let raw = name.into();
        if raw.trim().is_empty() {
            return Err(LanguageError::Empty);
        }
        if !raw.is_ascii() {
            return Err(LanguageError::NotAscii);
        }
        if raw.len() > MAX_LEN {
            return Err(LanguageError::TooLong { found: raw.len() });
        }
        let folded = raw.to_ascii_lowercase();
        let first = folded.chars().next().unwrap_or('\0');
        if !first.is_ascii_lowercase() {
            return Err(LanguageError::Leading { found: first });
        }
        for (index, character) in folded.char_indices() {
            if !is_allowed(character) {
                return Err(LanguageError::Character { character, index });
            }
        }
        Ok(Self(folded))
    }

    /// The canonical name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether a character may appear in a language name after the first.
const fn is_allowed(character: char) -> bool {
    character.is_ascii_lowercase()
        || character.is_ascii_digit()
        || matches!(character, '+' | '#' | '-' | '_')
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Language").field(&self.0).finish()
    }
}

impl FromStr for Language {
    type Err = LanguageError;

    fn from_str(text: &str) -> Result<Self, LanguageError> {
        Self::new(text)
    }
}

/// Why a name cannot be a language name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageError {
    /// The name is empty or only whitespace.
    Empty,
    /// The name is longer than `MAX_LEN`.
    TooLong {
        /// The length found.
        found: usize,
    },
    /// The name carries a character outside ASCII.
    NotAscii,
    /// The first character is not a letter.
    Leading {
        /// The first character found.
        found: char,
    },
    /// A character is outside the allowed set.
    Character {
        /// The offending character.
        character: char,
        /// Its index in the name.
        index: usize,
    },
}

impl fmt::Display for LanguageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a language name is not empty"),
            Self::TooLong { found } => write!(
                f,
                "a language name is at most {MAX_LEN} characters, this one is {found}"
            ),
            Self::NotAscii => f.write_str("a language name is ASCII"),
            Self::Leading { found } => {
                write!(f, "a language name starts with a letter, not `{found}`")
            }
            Self::Character { character, index } => write!(
                f,
                "`{character}` at index {index} is not allowed in a language name: letters, \
                 digits, `+`, `#`, `-` and `_` only"
            ),
        }
    }
}

impl std::error::Error for LanguageError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_the_build_cares_about_are_accepted() -> Result<(), LanguageError> {
        for name in ["rust", "python", "c++", "c#", "f#", "objective-c", "sql"] {
            assert_eq!(Language::new(name)?.as_str(), name);
        }
        Ok(())
    }

    #[test]
    fn case_is_folded() -> Result<(), LanguageError> {
        assert_eq!(Language::new("Rust")?.as_str(), "rust");
        assert_eq!(Language::new("RUST")?, Language::new("rust")?);
        Ok(())
    }

    #[test]
    fn a_name_that_cannot_be_a_language_is_refused() {
        assert_eq!(Language::new(""), Err(LanguageError::Empty));
        assert_eq!(Language::new("   "), Err(LanguageError::Empty));
        assert_eq!(
            Language::new("not a language"),
            Err(LanguageError::Character {
                character: ' ',
                index: 3,
            })
        );
        assert_eq!(
            Language::new("+rust"),
            Err(LanguageError::Leading { found: '+' })
        );
        assert_eq!(
            Language::new("r\u{e9}sum\u{e9}"),
            Err(LanguageError::NotAscii)
        );
        let long = "r".repeat(MAX_LEN + 1);
        assert_eq!(
            Language::new(long),
            Err(LanguageError::TooLong { found: MAX_LEN + 1 })
        );
    }
}
