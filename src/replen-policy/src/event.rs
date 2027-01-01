//! The trigger: what happened that requires a decision.
//!
//! This crate cannot own the event vocabulary - `replen-events` does - and it may
//! not depend on that crate to find out. So the trigger is reduced to the two
//! things a rung actually matches on: a [`Tag`] and, when the fact names one, a
//! subject.
//!
//! That reduction is deliberate. A policy that could inspect the whole payload
//! of an event would grow a dependency on the shape of every event in the
//! harness, and the ladder would stop being a table a human can read. A policy
//! asks "is this a `tool.requested` about `crates/replen-core`?" and the answer is
//! a lookup.

use serde::{Deserialize, Serialize};

use crate::replen_policy::name::Tag;

/// What happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    kind: Tag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
}

impl Event {
    /// An event with no subject.
    #[must_use]
    pub const fn new(kind: Tag) -> Self {
        Self {
            kind,
            subject: None,
        }
    }

    /// An event about a named subject.
    #[must_use]
    pub fn about(kind: Tag, subject: impl Into<String>) -> Self {
        Self {
            kind,
            subject: Some(subject.into()),
        }
    }

    /// The kind of fact.
    #[must_use]
    pub const fn kind(&self) -> &Tag {
        &self.kind
    }

    /// The subject it is about, if it names one.
    #[must_use]
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_keeps_its_kind_and_optional_subject() -> Result<(), Box<dyn std::error::Error>> {
        let kind = Tag::parse("tool.requested")?;
        let bare = Event::new(kind.clone());
        assert_eq!(bare.kind().as_str(), "tool.requested");
        assert_eq!(bare.subject(), None);
        let about = Event::about(kind, "crates/replen-core");
        assert_eq!(about.subject(), Some("crates/replen-core"));
        Ok(())
    }
}
