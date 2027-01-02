//! Why two items cannot run in one wave.
//!
//! Three rules, in the order the scheduler checks them:
//!
//! 1. **Declared scope.** Two items whose globs can name one path are
//!    serialized. This is the plan's own claim about what each item touches.
//! 2. **Exclusive keys.** A key such as `Cargo.lock` is a path no glob catches,
//!    because both items may be disjoint everywhere else.
//! 3. **Graph impact.** Two items whose scopes reach one node are serialized
//!    even when their paths are disjoint; see [`crate::replen_scheduler::impact`].
//!
//! The first denial wins, and each one names the pair or the node that caused
//! it. A conflict is not an error: the item keeps its place and is reconsidered
//! on the next schedule, which is what makes a busy wave a delay instead of a
//! failure.

use core::fmt;

use crate::replen_plan::{ExclusiveKey, Glob};

use crate::replen_scheduler::impact::{ImpactOverlap, ImpactSet};

/// One reason two items cannot share a wave.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Conflict {
    /// Their declared scope globs can name one path.
    Scope {
        /// The first item's glob.
        ours: Glob,
        /// The second item's glob.
        theirs: Glob,
    },
    /// They hold one exclusive key in common.
    Exclusive {
        /// The key both hold.
        key: ExclusiveKey,
    },
    /// Their graph impact sets meet, or the graph cannot prove they do not.
    Impact {
        /// The shared node, or `Unknown`.
        overlap: ImpactOverlap,
    },
}

impl Conflict {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Scope { .. } => "scope",
            Self::Exclusive { .. } => "exclusive",
            Self::Impact { .. } => "impact",
        }
    }
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scope { ours, theirs } => {
                write!(f, "scope {ours} meets {theirs}")
            }
            Self::Exclusive { key } => write!(f, "both hold the exclusive key {key}"),
            Self::Impact {
                overlap: ImpactOverlap::At(node),
            } => write!(f, "both reach {node}"),
            Self::Impact {
                overlap: ImpactOverlap::Unknown,
            } => f.write_str("the graph was truncated, so their impacts cannot be told apart"),
        }
    }
}

/// Whether two declared scopes can name one path.
#[must_use]
pub fn scope_conflict(one: &[Glob], other: &[Glob]) -> Option<Conflict> {
    for ours in one {
        for theirs in other {
            if crate::replen_scheduler::glob::overlap(ours, theirs) {
                return Some(Conflict::Scope {
                    ours: ours.clone(),
                    theirs: theirs.clone(),
                });
            }
        }
    }
    None
}

/// Whether two sets of exclusive keys meet.
#[must_use]
pub fn exclusive_conflict(one: &[ExclusiveKey], other: &[ExclusiveKey]) -> Option<Conflict> {
    one.iter()
        .find(|key| other.contains(key))
        .map(|key| Conflict::Exclusive { key: key.clone() })
}

/// Whether two impact sets meet.
#[must_use]
pub fn impact_conflict(one: &ImpactSet, other: &ImpactSet) -> Option<Conflict> {
    one.conflict(other)
        .map(|overlap| Conflict::Impact { overlap })
}
