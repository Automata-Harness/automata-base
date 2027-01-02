//! What a policy may look at: facts, authority, budget.
//!
//! A decision is a pure function of the [`Context`] and the [`Event`](crate::replen_policy::Event), which is
//! why this crate has no clock, no socket and no randomness: a decision that
//! reads the time is not reproducible, and a decision that reads the network
//! cannot be replayed.
//!
//! The three parts are deliberately different shapes:
//!
//! - [`State`] is a bag of named facts. This crate cannot own the shape of the
//!   world - `replen-events` does - so it takes the observable facts as strings
//!   and a policy names the ones it needs. A fact that is absent is absent,
//!   never defaulted.
//! - [`Permissions`] is the closed set of capabilities the caller holds. A
//!   capability that is not in the set is denied; there is no wildcard.
//! - [`Budget`] is arithmetic, in one unit, and the unit is whatever the
//!   reservation arithmetic uses.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// The observable facts a decision is made against.
///
/// Ordered, so two contexts built the same way render the same way and a
/// projection over them is reproducible.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct State {
    facts: BTreeMap<String, String>,
}

impl State {
    /// No facts.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace one fact.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.facts.insert(key.into(), value.into());
        self
    }

    /// Read one fact.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.facts.get(key).map(String::as_str)
    }

    /// Every fact, ordered by key.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.facts
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// How many facts there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.facts.len()
    }

    /// Whether there are no facts at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }
}

/// The capabilities the caller holds.
///
/// A set, not a pattern: a capability is granted or it is not, and an empty set
/// grants nothing. There is no wildcard, because a wildcard is a permission
/// that cannot be printed in an audit line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Permissions {
    granted: BTreeSet<String>,
}

impl Permissions {
    /// Nothing granted.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Grant one capability.
    #[must_use]
    pub fn allow(mut self, capability: impl Into<String>) -> Self {
        self.granted.insert(capability.into());
        self
    }

    /// Whether a capability is granted.
    #[must_use]
    pub fn allows(&self, capability: &str) -> bool {
        self.granted.contains(capability)
    }

    /// Every granted capability, ordered.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.granted.iter().map(String::as_str)
    }

    /// How many capabilities are granted.
    #[must_use]
    pub fn len(&self) -> usize {
        self.granted.len()
    }

    /// Whether nothing is granted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.granted.is_empty()
    }
}

/// A reservation and its spending, in one unit.
///
/// `used` may exceed `limit`: a settlement records what was actually spent, and
/// a spent-over budget must be representable rather than wrapped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    limit: u64,
    used: u64,
}

impl Budget {
    /// A budget of `limit` with nothing spent.
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self { limit, used: 0 }
    }

    /// The same budget after `used` was spent.
    #[must_use]
    pub const fn spent(self, used: u64) -> Self {
        Self { used, ..self }
    }

    /// The reservation.
    #[must_use]
    pub const fn limit(self) -> u64 {
        self.limit
    }

    /// What has been spent.
    #[must_use]
    pub const fn used(self) -> u64 {
        self.used
    }

    /// What is left, floored at zero.
    #[must_use]
    pub const fn remaining(self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    /// Whether a cost fits in what is left.
    #[must_use]
    pub const fn allows(self, cost: u64) -> bool {
        cost <= self.remaining()
    }
}

/// Everything a decision may read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    state: State,
    permissions: Permissions,
    budget: Budget,
}

impl Context {
    /// Assemble a context.
    #[must_use]
    pub const fn new(state: State, permissions: Permissions, budget: Budget) -> Self {
        Self {
            state,
            permissions,
            budget,
        }
    }

    /// The facts.
    #[must_use]
    pub const fn state(&self) -> &State {
        &self.state
    }

    /// The caller's authority.
    #[must_use]
    pub const fn permissions(&self) -> &Permissions {
        &self.permissions
    }

    /// The budget in force.
    #[must_use]
    pub const fn budget(&self) -> Budget {
        self.budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_are_ordered_and_absent_is_absent() {
        let state = State::new().with("b", "2").with("a", "1");
        assert_eq!(state.get("a"), Some("1"));
        assert_eq!(state.get("missing"), None);
        let keys: Vec<&str> = state.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(state.len(), 2);
    }

    #[test]
    fn an_empty_permission_set_grants_nothing() {
        let permissions = Permissions::new();
        assert!(!permissions.allows("fs.read"));
        assert!(permissions.is_empty());
        let permissions = permissions.allow("fs.read");
        assert!(permissions.allows("fs.read"));
        assert!(!permissions.allows("fs.write"));
        assert_eq!(permissions.len(), 1);
    }

    #[test]
    fn an_overspent_budget_has_no_remaining() {
        let budget = Budget::new(100).spent(150);
        assert_eq!(budget.remaining(), 0);
        assert!(budget.allows(0));
        assert!(!budget.allows(1));
        assert_eq!(Budget::new(100).spent(90).remaining(), 10);
        assert!(Budget::new(100).spent(90).allows(10));
        assert!(!Budget::new(100).spent(90).allows(11));
    }

    #[test]
    fn a_context_is_the_three_parts_it_was_built_from() {
        let context = Context::new(
            State::new().with("gate", "offline"),
            Permissions::new().allow("fs.read"),
            Budget::new(10),
        );
        assert_eq!(context.state().get("gate"), Some("offline"));
        assert!(context.permissions().allows("fs.read"));
        assert_eq!(context.budget().remaining(), 10);
    }
}
