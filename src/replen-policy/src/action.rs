//! Actions, their specification, and the closed set a request offers.
//!
//! Three types, and the split is the determinism boundary in miniature:
//!
//! - [`ActionSpec`] is the *shape* of an action: its name, the capability it
//!   needs and what it costs. A spec is configuration, chosen before any
//!   decision is made.
//! - [`AllowedActions`] is the closed set of specs a request offers. A name
//!   outside the set is not an action, and the schema handed to a model is
//!   generated from exactly this set.
//! - [`Action`] is a spec plus a target: the concrete thing to do. It is built
//!   only from a spec, so a cost or a capability can never be invented by the
//!   thing that proposes the action - a proposal names an action and a target,
//!   and the spec comes from the set the caller fixed.
//!
//! [`Action`] has no `Deserialize`. The only way to make one is to go through a
//! spec, so an action read back from a log cannot smuggle a cheaper cost into
//! the runtime.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_policy::name::ActionName;

/// The longest target this crate accepts.
pub const MAX_TARGET_LEN: usize = 512;

/// Why a target did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    /// The text was empty.
    Empty,
    /// The text was longer than [`MAX_TARGET_LEN`].
    TooLong {
        /// The length that was offered, in bytes.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The text started or ended with whitespace.
    Untrimmed,
    /// The text contained a control character.
    Control {
        /// The offending character.
        found: char,
        /// Its position in characters, from zero.
        index: usize,
    },
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a target cannot be empty"),
            Self::TooLong { len, max } => {
                write!(f, "a target is {len} bytes, the limit is {max}")
            }
            Self::Untrimmed => f.write_str("a target cannot start or end with whitespace"),
            Self::Control { found, index } => {
                write!(
                    f,
                    "a target contains the control character U+{:04X} at character {index}",
                    u32::from(*found)
                )
            }
        }
    }
}

impl std::error::Error for TargetError {}

/// What an action acts on: a path, an identifier, a name.
///
/// Free text, because the target of `note.write` is a note and the target of
/// `tool.run` is a path, and this crate has no business narrowing either. Two
/// rules only: not empty, and not padded with whitespace.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Target(String);

impl Target {
    /// Parse and validate.
    ///
    /// # Errors
    ///
    /// [`TargetError::Empty`] when the text is empty, [`TargetError::TooLong`]
    /// when it is longer than [`MAX_TARGET_LEN`] bytes,
    /// [`TargetError::Untrimmed`] when it starts or ends with whitespace, and
    /// [`TargetError::Control`] when it contains a control character.
    pub fn parse(text: impl Into<String>) -> Result<Self, TargetError> {
        let text = text.into();
        if text.is_empty() {
            return Err(TargetError::Empty);
        }
        if text.len() > MAX_TARGET_LEN {
            return Err(TargetError::TooLong {
                len: text.len(),
                max: MAX_TARGET_LEN,
            });
        }
        if text.trim() != text {
            return Err(TargetError::Untrimmed);
        }
        for (index, found) in text.chars().enumerate() {
            if found.is_control() {
                return Err(TargetError::Control { found, index });
            }
        }
        Ok(Self(text))
    }

    /// The text, borrowed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Target {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str> as Deserialize>::deserialize(deserializer)?;
        Self::parse(text.as_ref()).map_err(serde::de::Error::custom)
    }
}

/// The shape of an action: its name, the capability it needs, its cost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSpec {
    name: ActionName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capability: Option<String>,
    #[serde(default)]
    cost: u64,
}

impl ActionSpec {
    /// A spec that needs no capability and costs nothing.
    #[must_use]
    pub const fn new(name: ActionName) -> Self {
        Self {
            name,
            capability: None,
            cost: 0,
        }
    }

    /// Require a capability.
    #[must_use]
    pub fn requiring(mut self, capability: impl Into<String>) -> Self {
        self.capability = Some(capability.into());
        self
    }

    /// Charge a cost, in the budget's unit.
    #[must_use]
    pub const fn costing(mut self, cost: u64) -> Self {
        self.cost = cost;
        self
    }

    /// The name.
    #[must_use]
    pub const fn name(&self) -> &ActionName {
        &self.name
    }

    /// The capability this action needs, if any.
    #[must_use]
    pub fn capability(&self) -> Option<&str> {
        self.capability.as_deref()
    }

    /// What this action costs.
    #[must_use]
    pub const fn cost(&self) -> u64 {
        self.cost
    }

    /// Pair the spec with a target, producing the concrete action.
    #[must_use]
    pub fn act(&self, target: Target) -> Action {
        Action {
            name: self.name.clone(),
            target,
            capability: self.capability.clone(),
            cost: self.cost,
        }
    }
}

/// A concrete act: an action from the closed set, and what it acts on.
///
/// Built only from an [`ActionSpec`], never deserialised. See the module note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Action {
    name: ActionName,
    target: Target,
    #[serde(skip_serializing_if = "Option::is_none")]
    capability: Option<String>,
    cost: u64,
}

impl Action {
    /// The action's name.
    #[must_use]
    pub const fn name(&self) -> &ActionName {
        &self.name
    }

    /// What it acts on.
    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// The capability it needs, if any.
    #[must_use]
    pub fn capability(&self) -> Option<&str> {
        self.capability.as_deref()
    }

    /// What it costs.
    #[must_use]
    pub const fn cost(&self) -> u64 {
        self.cost
    }
}

/// The closed set of actions a request offers.
///
/// Ordered by name, so the schema generated from it is byte-stable and the
/// options offered to a human are listed in one order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllowedActions {
    specs: std::collections::BTreeMap<ActionName, ActionSpec>,
}

impl AllowedActions {
    /// No action allowed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow one action. A name that is already present is replaced, and the
    /// last spec wins: a set cannot hold two costs for one name.
    #[must_use]
    pub fn allow(mut self, spec: ActionSpec) -> Self {
        self.specs.insert(spec.name().clone(), spec);
        self
    }

    /// The spec for a name.
    #[must_use]
    pub fn get(&self, name: &ActionName) -> Option<&ActionSpec> {
        self.specs.get(name)
    }

    /// Whether a name is in the set.
    #[must_use]
    pub fn contains(&self, name: &ActionName) -> bool {
        self.specs.contains_key(name)
    }

    /// The names, ordered.
    pub fn names(&self) -> impl Iterator<Item = &ActionName> {
        self.specs.keys()
    }

    /// Pair a name from the set with a target, or `None` when the name is not
    /// allowed.
    #[must_use]
    pub fn act(&self, name: &ActionName, target: &Target) -> Option<Action> {
        self.get(name).map(|spec| spec.act(target.clone()))
    }

    /// How many actions are allowed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.specs.len()
    }

    /// Whether no action is allowed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Result<ActionName, crate::replen_policy::name::NameError> {
        ActionName::parse(text)
    }

    #[test]
    fn a_target_is_free_text_without_padding() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            Target::parse("crates/replen-core")?.as_str(),
            "crates/replen-core"
        );
        assert_eq!(Target::parse(""), Err(TargetError::Empty));
        assert_eq!(Target::parse(" padded "), Err(TargetError::Untrimmed));
        assert!(matches!(
            Target::parse("tab\there"),
            Err(TargetError::Control {
                found: '\t',
                index: 3
            })
        ));
        let long = "x".repeat(MAX_TARGET_LEN + 1);
        assert!(matches!(
            Target::parse(long),
            Err(TargetError::TooLong { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_spec_carries_its_cost_and_capability_into_the_action()
    -> Result<(), Box<dyn std::error::Error>> {
        let spec = ActionSpec::new(name("tool.write")?)
            .requiring("fs.write")
            .costing(50);
        let action = spec.act(Target::parse("crates/x")?);
        assert_eq!(action.name().as_str(), "tool.write");
        assert_eq!(action.capability(), Some("fs.write"));
        assert_eq!(action.cost(), 50);
        assert_eq!(action.target().as_str(), "crates/x");
        Ok(())
    }

    #[test]
    fn the_closed_set_looks_up_by_name() -> Result<(), Box<dyn std::error::Error>> {
        let set = AllowedActions::new()
            .allow(ActionSpec::new(name("tool.write")?).costing(50))
            .allow(ActionSpec::new(name("tool.read")?));
        assert_eq!(set.len(), 2);
        let names: Vec<&str> = set.names().map(ActionName::as_str).collect();
        assert_eq!(names, ["tool.read", "tool.write"], "names are ordered");
        let target = Target::parse("crates/x")?;
        assert_eq!(
            set.act(&name("tool.write")?, &target).map(|a| a.cost()),
            Some(50)
        );
        assert!(set.act(&name("tool.delete")?, &target).is_none());
        assert!(!set.contains(&name("tool.delete")?));
        Ok(())
    }

    #[test]
    fn a_spec_replaces_an_earlier_spec_of_the_same_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let set = AllowedActions::new()
            .allow(ActionSpec::new(name("tool.read")?).costing(1))
            .allow(ActionSpec::new(name("tool.read")?).costing(2));
        assert_eq!(set.len(), 1);
        assert_eq!(set.get(&name("tool.read")?).map(ActionSpec::cost), Some(2));
        Ok(())
    }
}
