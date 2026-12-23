//! Who is asking.
//!
//! Two principals, because the design turns on exactly one distinction: a
//! human may do a thing an agent may not. `ADR-0002` rung 5 makes a person the
//! only authority that can accept a risk, and `docs/permissions.md` says a
//! model may *propose* a plan edit or an item transition and may never
//! *perform* one.
//!
//! The default is [`Principal::Agent`]. A caller that does not say who it is
//! does not get to be a human, which is the same rule as "an `ask` with nobody
//! to answer it is a denial": the absence of a person is never a person's
//! consent.

use core::fmt;

use serde::{Deserialize, Serialize};

/// Who is making the request.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Principal {
    /// A model, a tool, a skill worker or an addon. The default.
    #[default]
    Agent,
    /// A person, through the CLI or the TUI.
    Human,
}

impl Principal {
    /// Whether this principal is a person.
    #[must_use]
    pub fn is_human(self) -> bool {
        self == Principal::Human
    }

    /// The word an explanation and an event use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Principal::Agent => "agent",
            Principal::Human => "human",
        }
    }
}

impl fmt::Display for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_that_does_not_say_who_it_is_is_not_a_human() {
        assert_eq!(Principal::default(), Principal::Agent);
        assert!(!Principal::default().is_human());
        assert!(Principal::Human.is_human());
        assert_eq!(Principal::Human.as_str(), "human");
    }
}
