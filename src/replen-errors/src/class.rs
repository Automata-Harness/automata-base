//! The three classes, and the one reaction each one earns.
//!
//! A class answers a single question - **may the same call succeed later?** - and
//! every code in the closed set has exactly one answer. That is the whole design:
//! `retryable` is not a field anybody sets, it is `class == Retryable`, so a code
//! cannot be both "do not retry" and "retry" at once.
//!
//! Three classes, and the mapping from the research's vocabulary is deliberate:
//!
//! | Class | The model's reaction | Covers |
//! |---|---|---|
//! | [`ErrorClass::Terminal`] | change the call; the hint names what to change | a bad argument (fixable), a missing permission or path (permanent) |
//! | [`ErrorClass::Retryable`] | wait `retry_after_ms` if given, then retry once | a timeout, a rate limit, a crashed kernel |
//! | [`ErrorClass::NeedsHuman`] | stop and say what a person must decide | a missing credential, an exhausted budget, a git conflict |
//!
//! *Fixable* and *permanent* are both `terminal`, because the class answers "who
//! retries" and in both cases nobody retries the same call. What separates them is
//! the next action: a fixable refusal's hint names the argument or the path, and a
//! permanent one's names the thing that is missing. A class has to earn a distinct
//! reaction, and these two earn the same one - change the call - differing only in
//! the next action, which [`crate::replen_errors::Catalog`] already holds per code. A fourth class
//! would be a second word for a reaction the set already carries, and the two
//! would drift the moment one gained an action the other did not.
//!
//! # Why the class is not stored on the report
//!
//! [`crate::replen_errors::ErrorReport`] has no `class` field for the same reason it has no
//! `retryable` field: a stored class can disagree with the code it came from, and
//! the disagreement would be invisible until a model retried a permanent failure.
//! The class is a function of the code, and [`crate::replen_errors::ErrorCode::class`] is that
//! function.

use core::fmt;

/// What a code's class says about retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorClass {
    /// The same call with the same input cannot succeed.
    Terminal,
    /// The same call may succeed later.
    Retryable,
    /// The run stops until a person decides.
    NeedsHuman,
}

impl ErrorClass {
    /// Every class, so a test can walk the set instead of naming it twice.
    pub const ALL: [Self; 3] = [Self::Terminal, Self::Retryable, Self::NeedsHuman];

    /// The word `docs/errors.md` uses for this class.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Retryable => "retryable",
            Self::NeedsHuman => "needs-human",
        }
    }

    /// Whether the same call may succeed later.
    ///
    /// The one place the flag is decided, so `retryable` cannot be set by hand
    /// anywhere in the tree.
    #[must_use]
    pub const fn retryable(self) -> bool {
        matches!(self, Self::Retryable)
    }

    /// What the model should do, in one clause.
    ///
    /// This is the class-level instruction; the per-code next action in
    /// [`crate::replen_errors::Catalog`] is the specific one, and it is what a refusal carries.
    #[must_use]
    pub const fn reaction(self) -> &'static str {
        match self {
            Self::Terminal => "change the call; the hint names what to change",
            Self::Retryable => "wait, then retry the same call once",
            Self::NeedsHuman => "stop and say what a person must decide",
        }
    }
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for ErrorClass {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ErrorClass {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let spelling = String::deserialize(deserializer)?;
        Self::ALL
            .into_iter()
            .find(|class| class.as_str() == spelling)
            .ok_or_else(|| {
                serde::de::Error::custom(format!("`{spelling}` is not a class in docs/errors.md"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_class_is_retryable() {
        let retryable: Vec<&str> = ErrorClass::ALL
            .iter()
            .filter(|class| class.retryable())
            .map(|class| class.as_str())
            .collect();
        assert_eq!(
            retryable,
            ["retryable"],
            "a class that retried and did not retry would make the flag a guess"
        );
    }

    #[test]
    fn every_class_names_a_reaction() {
        for class in ErrorClass::ALL {
            assert_ne!(class.reaction(), "");
            assert!(class.reaction().is_ascii(), "{class}");
            assert_eq!(class.to_string(), class.as_str());
        }
    }
}
