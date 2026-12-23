//! The capability vocabulary.
//!
//! A capability is what a caller asks for; a backend is how it is done. The two
//! are separate names on purpose: `search` is a capability, `ripgrep` is one
//! backend for it and `ugrep` is another, and which one is in force is
//! configuration rather than a constant inside a function (ADR-0003, layer 1).
//!
//! A capability also knows the configuration key that selects its backend,
//! `tools.backends.<capability>`. That is not a convenience: the refusal for an
//! unusable backend has to point at the line that chose it, and a refusal that
//! says "no such backend" without naming the key leaves the operator to guess
//! which of five lines is wrong.

use core::fmt;

use serde::Serialize;

/// One thing a caller can ask a tool for.
///
/// The list is closed and ordered. Closed, because a capability is a contract
/// the harness implements and a new one is a code change, not a config value;
/// ordered, because `doctor` and the event log print them in the same order on
/// every run, so two runs are comparable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// Finding text in the workspace: the searcher behind `fs.grep`-shaped
    /// queries.
    Search,
    /// Comparing two texts and reporting the hunks that differ.
    Diff,
    /// Structural queries and edits over syntax trees.
    Ast,
    /// Rendering and reading markup: Markdown to text, Markdown to a tree.
    Markdown,
    /// Laying out a graph for display, or declining to.
    GraphLayout,
}

impl Capability {
    /// Every capability, in the order `doctor` prints them.
    pub const ALL: [Self; 5] = [
        Self::Search,
        Self::Diff,
        Self::Ast,
        Self::Markdown,
        Self::GraphLayout,
    ];

    /// The name this capability carries in configuration and in the event log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Diff => "diff",
            Self::Ast => "ast",
            Self::Markdown => "markdown",
            Self::GraphLayout => "graph-layout",
        }
    }

    /// The backend the compiled-in defaults select.
    ///
    /// This is the value a workspace gets when `tools.toml` under the marker names nothing,
    /// and the fallback the registry reports when the file names a backend that
    /// does not exist. It is data here and not in a function, because the
    /// registry has to be able to answer "what would you have chosen instead"
    /// while refusing the choice the operator made.
    #[must_use]
    pub const fn default_backend(self) -> &'static str {
        match self {
            Self::Search => "ripgrep",
            Self::Diff => "imara",
            Self::Ast => "ast-grep",
            Self::Markdown => "pulldown-cmark",
            Self::GraphLayout => "sugiyama",
        }
    }

    /// The configuration key that selects this capability's backend.
    #[must_use]
    pub fn key(self) -> String {
        format!("tools.backends.{}", self.as_str())
    }

    /// The capability a configuration key names, if any.
    ///
    /// Used by the reader for `tools.toml` under the marker, which must refuse a capability
    /// it does not know rather than carry an entry nothing will ever consult.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.as_str() == name)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_capability_parses_back_from_its_own_name() {
        for capability in Capability::ALL {
            assert_eq!(
                Capability::parse(capability.as_str()),
                Some(capability),
                "{} does not round-trip",
                capability.as_str()
            );
        }
    }

    #[test]
    fn a_capability_key_is_the_dotted_tools_path() {
        assert_eq!(Capability::Search.key(), "tools.backends.search");
        assert_eq!(Capability::GraphLayout.key(), "tools.backends.graph-layout");
    }

    #[test]
    fn an_unknown_name_is_not_a_capability() {
        assert_eq!(Capability::parse("serch"), None);
        assert_eq!(Capability::parse("graph layout"), None);
    }
}
