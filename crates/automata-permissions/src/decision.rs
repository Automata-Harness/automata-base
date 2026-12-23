//! The three decisions, and the order they combine in.

use core::fmt;

use serde::{Deserialize, Serialize};

/// What the broker answers.
///
/// There are three, and there is no fourth: no `inherit`, no `unset`. An absent
/// rule is not a decision - it is the absence of one, and the class default
/// answers instead. The ordering of the variants is the ordering of
/// restrictiveness, so `Allow < Ask < Deny` and [`Decision::meet`] is `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// The action may proceed.
    Allow,
    /// The action needs a human answer. With no client to answer, it resolves
    /// to [`Decision::Deny`] (see [`Decision::resolve_ask`]).
    Ask,
    /// The action may not proceed.
    Deny,
}

impl Decision {
    /// The three decisions, widest first.
    pub const ALL: [Decision; 3] = [Decision::Allow, Decision::Ask, Decision::Deny];

    /// The word a rule and a log line use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }

    /// The stable code from `docs/errors.md`, when this decision is a refusal.
    ///
    /// `allow` and `ask` are not errors. `ask` becomes `permission.ask_timeout`
    /// only once a timeout has actually happened, which is the caller's fact,
    /// not the decision's.
    #[must_use]
    pub fn code(self) -> Option<&'static str> {
        match self {
            Decision::Allow | Decision::Ask => None,
            Decision::Deny => Some("permission.denied"),
        }
    }

    /// The more restrictive of two decisions. Permission is a meet, never a
    /// join: this is the whole of `ADR-0003` rule 1 expressed as a function.
    #[must_use]
    pub fn meet(self, other: Decision) -> Decision {
        if self >= other { self } else { other }
    }

    /// Whether a request may proceed without a human.
    #[must_use]
    pub fn is_allowed(self) -> bool {
        self == Decision::Allow
    }

    /// Resolve [`Decision::Ask`] for a caller that either has a client
    /// connected or does not.
    ///
    /// An `ask` with nobody to answer it is a denial, not a prompt into the
    /// void and never an implicit yes. This is `docs/permissions.md` rule 8 and
    /// it is a function so no caller can get it wrong twice.
    #[must_use]
    pub fn resolve_ask(self, has_client: bool) -> Decision {
        match self {
            Decision::Ask if !has_client => Decision::Deny,
            other => other,
        }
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
    fn deny_beats_ask_beats_allow_in_the_meet() {
        assert_eq!(Decision::Allow.meet(Decision::Deny), Decision::Deny);
        assert_eq!(Decision::Deny.meet(Decision::Allow), Decision::Deny);
        assert_eq!(Decision::Ask.meet(Decision::Allow), Decision::Ask);
        assert_eq!(Decision::Ask.meet(Decision::Deny), Decision::Deny);
        assert_eq!(Decision::Allow.meet(Decision::Allow), Decision::Allow);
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
    fn an_unanswered_ask_is_a_denial() {
        assert_eq!(Decision::Ask.resolve_ask(false), Decision::Deny);
        assert_eq!(Decision::Ask.resolve_ask(true), Decision::Ask);
        assert_eq!(Decision::Allow.resolve_ask(false), Decision::Allow);
        assert_eq!(Decision::Deny.resolve_ask(true), Decision::Deny);
    }

    #[test]
    fn only_a_denial_carries_a_code() {
        assert_eq!(Decision::Deny.code(), Some("permission.denied"));
        assert_eq!(Decision::Ask.code(), None);
        assert_eq!(Decision::Allow.code(), None);
    }
}
