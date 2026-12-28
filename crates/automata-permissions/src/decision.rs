//! The two decisions, and the order they combine in.

use core::fmt;

use serde::{Deserialize, Serialize};

/// What the broker answers.
///
/// There are two, and there is no third: no `inherit`, no `unset`, no `ask`.
/// An absent rule is not a decision - it is the absence of one, and the class
/// default answers instead. The ordering of the variants is the ordering of
/// restrictiveness, so `Allow < Deny` and [`Decision::meet`] is `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// The action may proceed.
    Allow,
    /// The action may not proceed.
    Deny,
}

impl Decision {
    /// The two decisions, widest first.
    pub const ALL: [Decision; 2] = [Decision::Allow, Decision::Deny];

    /// The word a rule and a log line use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
        }
    }

    /// The stable code from `docs/errors.md`, when this decision is a refusal.
    ///
    /// `allow` is not an error.
    #[must_use]
    pub fn code(self) -> Option<&'static str> {
        match self {
            Decision::Allow => None,
            Decision::Deny => Some("permission.denied"),
        }
    }

    /// The more restrictive of two decisions. Permission is a meet, never a
    /// join: this is the whole of `ADR-0003` rule 1 expressed as a function.
    #[must_use]
    pub fn meet(self, other: Decision) -> Decision {
        if self >= other { self } else { other }
    }

    /// Whether a request may proceed.
    #[must_use]
    pub fn is_allowed(self) -> bool {
        self == Decision::Allow
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_beats_allow_in_the_meet() {
        assert_eq!(Decision::Allow.meet(Decision::Deny), Decision::Deny);
        assert_eq!(Decision::Deny.meet(Decision::Allow), Decision::Deny);
        assert_eq!(Decision::Allow.meet(Decision::Allow), Decision::Allow);
        assert_eq!(Decision::Deny.meet(Decision::Deny), Decision::Deny);
        for decision in Decision::ALL {
            assert_eq!(decision.meet(decision), decision);
        }
    }

    #[test]
    fn the_meet_is_commutative_and_associative() {
        for a in Decision::ALL {
            for b in Decision::ALL {
                assert_eq!(a.meet(b), b.meet(a));
                for c in Decision::ALL {
                    assert_eq!(a.meet(b).meet(c), a.meet(b.meet(c)));
                }
            }
        }
    }

    #[test]
    fn only_a_denial_carries_a_code() {
        assert_eq!(Decision::Deny.code(), Some("permission.denied"));
        assert_eq!(Decision::Allow.code(), None);
    }
}
