//! The five scopes, widest first.

use core::fmt;

use serde::{Deserialize, Serialize};

/// Which layer a rule came from.
///
/// The ordering is the order the broker consults them: [`Scope::Global`] is the
/// widest, [`Scope::Role`] the narrowest. A narrower scope can only make the
/// answer more restrictive, never less - the one exception in the design is a
/// human [`Grant`](crate::Grant), which is not a scope and is not a rule.
///
/// The design documents describe the middle layers by their source rather than
/// by these names: `docs/permissions.md` calls them agent profile, skill or
/// addon declaration, and session grant. That document was rewritten in the same
/// change to use the five names below, so the mapping is no longer needed to
/// read either side: agent profile is [`Scope::Role`], a skill or addon
/// declaration is [`Scope::Session`] for one loaded into a session and
/// [`Scope::Project`] for one that ships with the project, and a session grant
/// is a [`Grant`](crate::Grant) rather than a scope at all, because it widens
/// instead of narrowing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// `~/.config/automata/permissions.toml`.
    Global,
    /// `<workspace>/<marker>/permissions.toml`.
    Workspace,
    /// A child directory's `<marker>/permissions.toml`, narrower than the
    /// workspace and applying only to its own subtree.
    Child,
    /// A project inside the workspace.
    Project,
    /// One session's own declaration, including a skill or addon loaded into
    /// it.
    Session,
    /// The profile of the agent making the call.
    Role,
}

impl Scope {
    /// The six scopes, widest first.
    pub const ALL: [Scope; 6] = [
        Scope::Global,
        Scope::Workspace,
        Scope::Child,
        Scope::Project,
        Scope::Session,
        Scope::Role,
    ];

    /// The word a rule and a log line use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Workspace => "workspace",
            Scope::Child => "child",
            Scope::Project => "project",
            Scope::Session => "session",
            Scope::Role => "role",
        }
    }

    /// How far from the user this scope sits: 0 for global, 4 for role.
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Scope::Global => 0,
            Scope::Workspace => 1,
            Scope::Child => 2,
            Scope::Project => 3,
            Scope::Session => 4,
            Scope::Role => 5,
        }
    }

    /// Whether `self` is consulted after `other`, that is, whether `self` is
    /// the narrower of the two.
    #[must_use]
    pub fn is_narrower_than(self, other: Scope) -> bool {
        self.rank() > other.rank()
    }

    /// The narrower of two scopes.
    #[must_use]
    pub fn narrowest(self, other: Scope) -> Scope {
        if self.rank() >= other.rank() {
            self
        } else {
            other
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scopes_are_ordered_widest_first() {
        let ranks: Vec<u8> = Scope::ALL.iter().map(|scope| scope.rank()).collect();
        assert_eq!(ranks, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(Scope::Global.as_str(), "global");
        assert_eq!(Scope::Child.as_str(), "child");
        assert_eq!(Scope::Role.as_str(), "role");
    }

    #[test]
    fn narrower_is_later_and_the_narrowest_wins() {
        assert!(Scope::Role.is_narrower_than(Scope::Workspace));
        assert!(!Scope::Global.is_narrower_than(Scope::Workspace));
        assert_eq!(Scope::Global.narrowest(Scope::Role), Scope::Role);
        assert_eq!(Scope::Session.narrowest(Scope::Project), Scope::Session);
    }
}
