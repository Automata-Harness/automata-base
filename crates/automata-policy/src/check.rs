//! The six things a proposal is checked against.
//!
//! `SPEC.md` section 4 lists them: preconditions, policy, permissions, budget,
//! schema and invariants. The list is closed, and it is one enum rather than
//! six booleans so that a rejection names which one failed and the event log
//! can be grouped by it.

use serde::{Deserialize, Serialize};

/// One of the six checks a decision passes before it becomes an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Check {
    /// A stated precondition holds in the context.
    Precondition,
    /// No deterministic rung of the ladder would have decided otherwise.
    Policy,
    /// The action's capability is granted to the caller.
    Permission,
    /// The action's cost fits the remaining budget.
    Budget,
    /// The proposal matches the request's closed action set and schema.
    Schema,
    /// A rule about the proposal itself: cited evidence exists, confidence is
    /// a probability, the rationale is not empty.
    Invariant,
}

impl Check {
    /// Every check, in the order a rejection reports them.
    pub const ALL: [Check; 6] = [
        Check::Precondition,
        Check::Policy,
        Check::Permission,
        Check::Budget,
        Check::Schema,
        Check::Invariant,
    ];

    /// The position in [`Check::ALL`], which is the order a violation list is
    /// sorted into.
    ///
    /// A sort key taken from this position cannot drift from the list the
    /// design names, where `Ord` can: a derived `Ord` agrees with `ALL` only
    /// while the variants happen to be declared in that order, so swapping two
    /// declarations silently reorders a caller's violation list. `rank` is
    /// derived from `ALL` itself, and `the_derived_order_agrees_with_all` pins
    /// the two together for the callers that still sort by `Ord`.
    #[must_use]
    pub fn rank(self) -> usize {
        Check::ALL
            .iter()
            .position(|check| *check == self)
            .unwrap_or(Check::ALL.len())
    }

    /// The wire form, used in a violation and in a constraint.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Check::Precondition => "precondition",
            Check::Policy => "policy",
            Check::Permission => "permission",
            Check::Budget => "budget",
            Check::Schema => "schema",
            Check::Invariant => "invariant",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_check_is_ranked_by_its_position_in_all() {
        for (index, check) in Check::ALL.iter().enumerate() {
            assert_eq!(check.rank(), index, "{check:?} has the wrong rank");
        }
    }

    #[test]
    fn the_derived_order_agrees_with_all() {
        // `Ord` is a public sort key, so a caller may sort by it. That is only
        // `ALL` order while the variants are declared in `ALL` order, and this
        // is the test that says so: swapping two declarations reds here rather
        // than quietly changing what a caller reads.
        let mut shuffled = [
            Check::Invariant,
            Check::Budget,
            Check::Precondition,
            Check::Schema,
            Check::Permission,
            Check::Policy,
        ];
        shuffled.sort();
        assert_eq!(
            shuffled,
            Check::ALL,
            "the derived Ord disagrees with Check::ALL; sort by Check::rank"
        );
    }

    #[test]
    fn every_check_has_a_distinct_wire_form() {
        let wires: Vec<&str> = Check::ALL.iter().map(|check| check.as_wire()).collect();
        for (index, wire) in wires.iter().enumerate() {
            assert!(
                !wire.is_empty(),
                "check {} has an empty wire form",
                Check::ALL[index].as_wire()
            );
            assert!(
                !wires[index + 1..].contains(wire),
                "duplicate wire form {wire}"
            );
        }
    }
}
