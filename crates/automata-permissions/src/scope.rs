//! The five scopes, widest first.

use core::fmt;

use serde::{Deserialize, Serialize};

/// Which layer a rule came from.
///
/// The ordering is the order the broker consults them: [`Scope::Global`] is the
/// widest, [`Scope::Role`] the narrowest. A narrower scope can only make the
/// answer more restrictive, never less.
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
    pub const ALL: [Self; 6] = [
        Self::Global,
        Self::Workspace,
        Self::Child,
        Self::Project,
        Self::Session,
        Self::Role,
    ];

    /// The word a rule and a log line use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Workspace => "workspace",
            Self::Child => "child",
            Self::Project => "project",
            Self::Session => "session",
            Self::Role => "role",
        }
    }

    /// How far from the user this scope sits: 0 for global, 4 for role.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Workspace => 1,
            Self::Child => 2,
            Self::Project => 3,
            Self::Session => 4,
            Self::Role => 5,
        }
    }

    /// Whether `self` is consulted after `other`, that is, whether `self` is
    /// the narrower of the two.
    #[must_use]
    pub const fn is_narrower_than(self, other: Self) -> bool {
        self.rank() > other.rank()
    }

    /// The narrower of two scopes.
    #[must_use]
    pub const fn narrowest(self, other: Self) -> Self {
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
