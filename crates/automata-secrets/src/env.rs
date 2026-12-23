//! The environment, behind a trait.
//!
//! The last source in the resolution order is the environment variable the
//! provider entry declares. Reading it through a trait rather than through
//! `std::env` directly is what makes the order testable without a test that
//! mutates the process environment: two tests writing the same variable race,
//! and a test that leaves one behind poisons every test after it.
//!
//! [`MapEnvironment`] is the fixed map those tests use, and it is public
//! because a later item needs the same thing for the allowlisted environment
//! handed to a kernel or an MCP server: that environment is a map that is
//! built, not inherited.

use std::collections::BTreeMap;

/// Where an environment variable can be looked up.
pub trait Environment: Send + Sync {
    /// The value of one variable, or `None` when it is unset or not valid
    /// UTF-8. A credential that is not UTF-8 cannot be sent in a header, so it
    /// is treated as absent rather than mangled.
    fn get(&self, name: &str) -> Option<String>;
}

/// The process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnvironment;

impl Environment for ProcessEnvironment {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// An environment built from a fixed map.
///
/// Nothing is inherited: a variable that was not inserted is absent. That is
/// the property an allowlist needs, and the property a test needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapEnvironment {
    values: BTreeMap<String, String>,
}

impl MapEnvironment {
    /// An empty environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert one variable.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.insert(name.into(), value.into());
    }

    /// Insert one variable, chainable.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.insert(name, value);
        self
    }
}

impl Environment for MapEnvironment {
    fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_environment_inherits_nothing() {
        let environment = MapEnvironment::new().with("DECLARED", "yes");
        assert_eq!(environment.get("DECLARED"), Some("yes".to_owned()));
        assert_eq!(environment.get("PATH"), None);
    }

    #[test]
    fn inserting_twice_keeps_the_last_value() {
        let mut environment = MapEnvironment::new();
        environment.insert("KEY", "first");
        environment.insert("KEY", "second");
        assert_eq!(environment.get("KEY"), Some("second".to_owned()));
    }
}
