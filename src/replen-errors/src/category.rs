//! The categories a code is grouped under.
//!
//! A category is the namespace half of a code - `permission` in
//! `permission.denied` - and it is the unit `docs/errors.md` groups its table by.
//! It exists for a reader, not for the model: a model branches on the code, but a
//! person looking for "which refusals does the sandbox produce" needs the rows in
//! one place, and a list of every code sorted alphabetically is not that place.
//!
//! The mapping is a function of the code, like the class, so a category cannot be
//! attached to the wrong code. [`crate::replen_errors::ErrorCode::category`] is the function, and
//! a test reads `docs/errors.md` and asserts every code sits under its own
//! category's heading.

use core::fmt;

/// One group of codes, named after the namespace half of the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    /// `permission.*`: the policy, the ask flow and the grants.
    Permission,
    /// `path.*`: containment and resolution of a path.
    Path,
    /// `sandbox.*`: the kernel's containment ruleset.
    Sandbox,
    /// `kernel.*`: the kernel process and its snapshots.
    Kernel,
    /// `session.*`: the session directory and its per-run files.
    Session,
    /// `tool.*`: the capability surface.
    Tool,
    /// `net.*`: the network policy and the socket.
    Net,
    /// `secret.*`: credential resolution.
    Secret,
    /// `provider.*`: the model provider.
    Provider,
    /// `trust.*`: a checkout artifact nobody accepted.
    Trust,
    /// `budget.*`: spend and reservation.
    Budget,
    /// `schema.*`: a document that does not fit its schema.
    Schema,
    /// `config.*`: the configuration layers a run is built from.
    Config,
    /// `state.*`: the event-sourced projection.
    State,
    /// `gate.*`: the offline, integration and live gates.
    Gate,
    /// `git.*`: the git policy and merges.
    Git,
    /// `mcp.*`: an external MCP server.
    Mcp,
    /// `protocol.*`: the client protocol.
    Protocol,
    /// `internal.*`: a harness bug.
    Internal,
}

impl Category {
    /// Every category, in the order `docs/errors.md` lists them.
    pub const ALL: [Self; 19] = [
        Self::Permission,
        Self::Path,
        Self::Sandbox,
        Self::Kernel,
        Self::Session,
        Self::Tool,
        Self::Net,
        Self::Secret,
        Self::Provider,
        Self::Trust,
        Self::Budget,
        Self::Schema,
        Self::Config,
        Self::State,
        Self::Gate,
        Self::Git,
        Self::Mcp,
        Self::Protocol,
        Self::Internal,
    ];

    /// The namespace half of every code in this category.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Path => "path",
            Self::Sandbox => "sandbox",
            Self::Kernel => "kernel",
            Self::Session => "session",
            Self::Tool => "tool",
            Self::Net => "net",
            Self::Secret => "secret",
            Self::Provider => "provider",
            Self::Trust => "trust",
            Self::Budget => "budget",
            Self::Schema => "schema",
            Self::Config => "config",
            Self::State => "state",
            Self::Gate => "gate",
            Self::Git => "git",
            Self::Mcp => "mcp",
            Self::Protocol => "protocol",
            Self::Internal => "internal",
        }
    }

    /// The fragment that addresses this category's heading in `docs/errors.md`.
    ///
    /// The document's headings are the category names, so the anchor is the name;
    /// keeping it here means a link a refusal carries cannot point at a heading
    /// that was renamed.
    #[must_use]
    pub const fn anchor(self) -> &'static str {
        self.as_str()
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for Category {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for Category {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let spelling = String::deserialize(deserializer)?;
        Self::ALL
            .into_iter()
            .find(|category| category.as_str() == spelling)
            .ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "`{spelling}` is not a category in docs/errors.md"
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_categories_are_the_namespaces() {
        let mut names: Vec<&str> = Category::ALL
            .iter()
            .map(|category| category.as_str())
            .collect();
        let count = Category::ALL.len();
        assert_eq!(names.len(), count);
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "two categories share a namespace");
        for name in names {
            assert!(name.is_ascii() && !name.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_category_is_its_own_anchor() {
        for category in Category::ALL {
            assert_eq!(category.to_string(), category.anchor());
        }
    }
}
