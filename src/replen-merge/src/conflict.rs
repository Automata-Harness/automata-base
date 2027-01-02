//! Conflict classification, the escalation ladder, and what a resolution owes.
//!
//! A conflict is not a failure of the merge; it is a piece of work. This module
//! is the deterministic half of that work: it decides what kind of conflict it
//! is and who owns it, and it refuses to pretend a side was not dropped.
//!
//! # Mechanical and semantic, and who may act
//!
//! A **mechanical** conflict is one the tree can regenerate from its inputs: a
//! lockfile, a generated census, an artifact a `--check` mode can reproduce.
//! [`Policy`] carries the rules, each a [`Pattern`] and the gate that regenerates
//! it. When every conflicted path has a rule, the lane adapter runs those gates
//! and commits the result; the content is whatever the generator says, which is
//! deterministic by construction. When any path has no rule, the conflict is
//! **semantic** and no side is taken.
//!
//! # The escalation ladder
//!
//! A semantic conflict goes back to the implementer first: they wrote the
//! change and know what it was doing. A second conflict on the same item is
//! evidence that the implementer cannot resolve it alone, so [`escalate`]
//! produces a [`Escalation::ConflictItem`] whose scope is the conflicted paths.
//! That is a work item, not a state: the four item states stay four
//! (`SPEC.md` section 10), and `A6.14` owns the recorded merge attempt and the
//! resolver that follows it.
//!
//! # Destructive resolutions need a human
//!
//! `--ours` and `--theirs` are not resolutions. [`admit`] accepts a resolution
//! that keeps both sides, or a supersession that names which side it replaces
//! and why; it sends a wholesale side, an unexplained supersession and a
//! dropped path to a human. The function is small on purpose: it is a policy
//! decision at the determinism boundary, not a check the resolver can talk its
//! way past.
//!
//! # What this module does not do
//!
//! It does not run a command, read a tree, or write a board file. The lane
//! adapter executes the regeneration gates; the coordinator records the
//! escalation. A second resolver here would be a second answer to "who fixes
//! this", and `A6.14` is already that answer.

use crate::replen_git::LaneName;

use crate::replen_merge::gate::Gate;

/// Where a merge stopped.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ConflictOperation {
    /// Bringing the integration branch into an item's lane.
    Sync,
    /// Landing the lane on the integration branch.
    Land,
}

impl ConflictOperation {
    /// The word a record uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Land => "landing",
        }
    }
}

/// A path pattern a mechanical rule is declared against.
///
/// The language is deliberately smaller than the board's scope globs. A
/// mechanical rule is a claim that one generator owns one path, and an exact
/// path, a basename, a suffix or a directory prefix says that without a second
/// wildcard matcher to maintain. `*` and `?` are literal here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Pattern {
    /// The repository-relative path, exactly.
    Exact(String),
    /// The final path component, at any depth.
    Basename(String),
    /// The path's suffix, such as `.lock`.
    Suffix(String),
    /// The path's prefix, such as `generated/`.
    Prefix(String),
}

impl Pattern {
    /// Whether `path` is owned by this pattern.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        match self {
            Self::Exact(expected) => path == expected,
            Self::Basename(name) => path.rsplit('/').next() == Some(name),
            Self::Suffix(suffix) => path.ends_with(suffix),
            Self::Prefix(prefix) => path.starts_with(prefix),
        }
    }
}

/// One deterministic regeneration for one path pattern.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mechanical {
    pattern: Pattern,
    command: Gate,
}

impl Mechanical {
    /// A rule: when a conflicted path matches `pattern`, run `command`.
    #[must_use]
    pub const fn new(pattern: Pattern, command: Gate) -> Self {
        Self { pattern, command }
    }

    /// A rule for one exact repository-relative path.
    #[must_use]
    pub fn path(path: impl Into<String>, command: Gate) -> Self {
        Self::new(Pattern::Exact(path.into()), command)
    }

    /// A rule for a file name at any depth.
    #[must_use]
    pub fn basename(name: impl Into<String>, command: Gate) -> Self {
        Self::new(Pattern::Basename(name.into()), command)
    }

    /// A rule for every path with this suffix.
    #[must_use]
    pub fn suffix(suffix: impl Into<String>, command: Gate) -> Self {
        Self::new(Pattern::Suffix(suffix.into()), command)
    }

    /// Whether this rule owns `path`.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        self.pattern.matches(path)
    }

    /// The gate that regenerates the path.
    #[must_use]
    pub const fn command(&self) -> &Gate {
        &self.command
    }
}

/// How a lane is brought up to date with the integration branch.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Bring {
    /// Merge `replen/dev` into the lane. The reviewed commit stays a parent of the
    /// sync commit and nothing is rewritten.
    Merge,
    /// Rebase the lane onto `replen/dev`. Refused by the queue: it rewrites the
    /// reviewed commit's identity, and nothing here force-pushes.
    Rebase,
}

/// The queue's policy: how to sync a lane, and what may regenerate a conflict.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Policy {
    bring: Bring,
    mechanical: Vec<Mechanical>,
}

impl Default for Policy {
    fn default() -> Self {
        Self::merge()
    }
}

impl Policy {
    /// The only policy that keeps history append-only.
    #[must_use]
    pub const fn merge() -> Self {
        Self {
            bring: Bring::Merge,
            mechanical: Vec::new(),
        }
    }

    /// A policy that would rebase. Constructed so the refusal has a value to
    /// refuse rather than a rule nobody can reach.
    #[must_use]
    pub const fn rebase() -> Self {
        Self {
            bring: Bring::Rebase,
            mechanical: Vec::new(),
        }
    }

    /// Declare one mechanical rule. Rules are tried in declaration order.
    #[must_use]
    pub fn with_mechanical(mut self, rule: Mechanical) -> Self {
        self.mechanical.push(rule);
        self
    }

    /// How the policy brings the integration branch into a lane.
    #[must_use]
    pub const fn bring(&self) -> Bring {
        self.bring
    }

    /// The first rule that owns `path`.
    #[must_use]
    pub fn rule_for(&self, path: &str) -> Option<&Mechanical> {
        self.mechanical.iter().find(|rule| rule.matches(path))
    }

    /// Classify the unmerged paths git reported.
    ///
    /// Every path must have a rule before the conflict is mechanical. One
    /// unowned path makes the whole conflict semantic, because a regeneration
    /// that covers four files and leaves the fifth is a partial resolution
    /// dressed as a complete one. Commands are deduplicated in declaration
    /// order: one generator that owns two paths runs once.
    #[must_use]
    pub fn classify(&self, paths: &[String]) -> ConflictPlan {
        if paths.is_empty() {
            return ConflictPlan::Empty;
        }
        let mut commands: Vec<Gate> = Vec::new();
        for path in paths {
            let Some(rule) = self.rule_for(path) else {
                return ConflictPlan::Semantic {
                    paths: paths.to_vec(),
                };
            };
            if !commands.contains(rule.command()) {
                commands.push(rule.command().clone());
            }
        }
        ConflictPlan::Mechanical {
            paths: paths.to_vec(),
            commands,
        }
    }
}

/// What the policy says about a set of unmerged paths.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConflictPlan {
    /// Every path is owned by a generator; run these gates, then stage.
    Mechanical {
        /// Every unmerged path.
        paths: Vec<String>,
        /// The distinct regeneration gates, in declaration order.
        commands: Vec<Gate>,
    },
    /// At least one path has no rule; no side is taken.
    Semantic {
        /// Every unmerged path.
        paths: Vec<String>,
    },
    /// Git reported no path, which is not a classification.
    Empty,
}

/// Who a semantic conflict goes to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Escalation {
    /// The implementer gets the conflict first.
    ToImplementer {
        /// The item.
        item: LaneName,
        /// Where the merge stopped.
        operation: ConflictOperation,
        /// The unmerged paths.
        paths: Vec<String>,
        /// Which attempt this is, starting at one.
        attempt: u32,
    },
    /// A second conflict on the same item becomes its own work item.
    ConflictItem {
        /// The item whose work conflicts.
        item: LaneName,
        /// Where the merge stopped.
        operation: ConflictOperation,
        /// The unmerged paths, which are the new item's scope.
        paths: Vec<String>,
        /// Which attempt this is, at least two.
        attempt: u32,
    },
}

impl Escalation {
    /// The item the conflict belongs to.
    #[must_use]
    pub const fn item(&self) -> &LaneName {
        match self {
            Self::ToImplementer { item, .. } | Self::ConflictItem { item, .. } => item,
        }
    }

    /// The unmerged paths.
    #[must_use]
    pub fn paths(&self) -> &[String] {
        match self {
            Self::ToImplementer { paths, .. } | Self::ConflictItem { paths, .. } => paths,
        }
    }
}

/// The hand-off for a semantic conflict, given how many came before it.
///
/// `prior` is the count already recorded for this item, so the first conflict
/// is `prior == 0`. The ladder is monotonic: once an item has a conflict item,
/// every later conflict is another one, never a silent return to the first
/// rung.
#[must_use]
pub fn escalate(
    item: &LaneName,
    operation: ConflictOperation,
    paths: Vec<String>,
    prior: u32,
) -> Escalation {
    let attempt = prior.saturating_add(1);
    if attempt < 2 {
        Escalation::ToImplementer {
            item: item.clone(),
            operation,
            paths,
            attempt,
        }
    } else {
        Escalation::ConflictItem {
            item: item.clone(),
            operation,
            paths,
            attempt,
        }
    }
}

/// Which side a resolution replaces.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Side {
    /// The integration branch's version.
    Integration,
    /// The lane's version.
    Lane,
}

/// What a resolver did, as a proposal the evidence rule can judge.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// Both sides' intent survived, by hand or by a union.
    KeepBoth,
    /// One side was superseded, and the reason says why its premise is gone.
    Supersede {
        /// The side that does not survive.
        side: Side,
        /// Why it no longer applies.
        reason: String,
    },
    /// Keep the integration side wholesale.
    TakeIntegration,
    /// Keep the lane side wholesale.
    TakeLane,
    /// Remove the conflicted path.
    Drop {
        /// The path that would be removed.
        path: String,
    },
}

/// Whether a proposal may go to review, or needs a person first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Admission {
    /// The resolution may be reviewed like any other change.
    Review,
    /// A human must decide before the resolution is recorded.
    Human {
        /// Why the decision is not the resolver's.
        reason: &'static str,
    },
}

/// Judge a proposed resolution.
///
/// The three destructive forms are named individually so the refusal can say
/// what is wrong: taking one side deletes the other lane's work, and dropping a
/// path is the same deletion with extra steps. A supersession is different: it
/// records that a side's premise is gone, which is a decision with a reason
/// attached, not a silent `--theirs`.
#[must_use]
pub fn admit(resolution: &Resolution) -> Admission {
    match resolution {
        Resolution::KeepBoth => Admission::Review,
        Resolution::Supersede { reason, .. } => {
            if reason.trim().is_empty() {
                Admission::Human {
                    reason: "a superseded side needs the reason it no longer applies",
                }
            } else {
                Admission::Review
            }
        }
        Resolution::TakeIntegration => Admission::Human {
            reason: "taking the integration side wholesale deletes the lane's work",
        },
        Resolution::TakeLane => Admission::Human {
            reason: "taking the lane side wholesale deletes what integration already carries",
        },
        Resolution::Drop { .. } => Admission::Human {
            reason: "dropping a conflicted path is a destructive resolution",
        },
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_git::LaneName;

    use super::{
        Admission, ConflictOperation, ConflictPlan, Escalation, Mechanical, Pattern, Policy,
        Resolution, Side, admit, escalate,
    };
    use crate::replen_merge::gate::Gate;

    fn lane(name: &str) -> LaneName {
        match LaneName::new(name) {
            Ok(lane) => lane,
            Err(error) => panic!("{name} must be a lane name: {error}"),
        }
    }

    fn lock_gate() -> Gate {
        Gate::labelled("regenerate lock", "cargo").with_args(["generate-lockfile"])
    }

    #[test]
    fn a_conflict_without_a_rule_is_semantic() {
        let policy = Policy::merge();
        match policy.classify(&[String::from("src/main.rs")]) {
            ConflictPlan::Semantic { paths } => assert_eq!(paths, ["src/main.rs"]),
            other => panic!("an unowned path was classified mechanically: {other:?}"),
        }
    }

    #[test]
    fn one_unowned_path_makes_the_whole_conflict_semantic() {
        let policy = Policy::merge().with_mechanical(Mechanical::path("Cargo.lock", lock_gate()));
        let paths = [String::from("Cargo.lock"), String::from("src/main.rs")];
        match policy.classify(&paths) {
            ConflictPlan::Semantic { paths } => assert_eq!(paths.len(), 2),
            other => panic!("a mixed conflict was classified mechanically: {other:?}"),
        }
    }

    #[test]
    fn one_generator_owns_every_path_it_covers_once() {
        let policy = Policy::merge()
            .with_mechanical(Mechanical::suffix(".lock", lock_gate()))
            .with_mechanical(Mechanical::basename("Cargo.lock", lock_gate()));
        let paths = [String::from("Cargo.lock"), String::from("uv.lock")];
        match policy.classify(&paths) {
            ConflictPlan::Mechanical { commands, paths } => {
                assert_eq!(paths.len(), 2);
                assert_eq!(commands.len(), 1, "the same gate was queued twice");
            }
            other => panic!("two lockfiles were not mechanical: {other:?}"),
        }
    }

    #[test]
    fn patterns_are_the_small_language_they_claim() {
        assert!(Pattern::Exact(String::from("Cargo.lock")).matches("Cargo.lock"));
        assert!(!Pattern::Exact(String::from("Cargo.lock")).matches("uv.lock"));
        assert!(Pattern::Basename(String::from("Cargo.lock")).matches("a/b/Cargo.lock"));
        assert!(Pattern::Suffix(String::from(".lock")).matches("a/Cargo.lock"));
        assert!(Pattern::Prefix(String::from("gen/")).matches("gen/a.rs"));
        assert!(!Pattern::Basename(String::from("Cargo.lock")).matches("Cargo.lock.bak"));
    }

    #[test]
    fn conflict_escalates_from_the_implementer_to_its_own_item() {
        let item = lane("A6.9");
        let first = escalate(
            &item,
            ConflictOperation::Sync,
            vec![String::from("src/main.rs")],
            0,
        );
        assert!(matches!(
            first,
            Escalation::ToImplementer { attempt: 1, .. }
        ));
        let second = escalate(
            &item,
            ConflictOperation::Sync,
            vec![String::from("src/main.rs")],
            1,
        );
        match second {
            Escalation::ConflictItem {
                item: named,
                paths,
                attempt,
                ..
            } => {
                assert_eq!(named, item);
                assert_eq!(paths, ["src/main.rs"]);
                assert_eq!(attempt, 2);
            }
            Escalation::ToImplementer { .. } => {
                panic!("the second conflict did not become an item")
            }
        }
    }

    #[test]
    fn destructive_resolution_needs_a_human() {
        assert!(matches!(
            admit(&Resolution::TakeIntegration),
            Admission::Human { .. }
        ));
        assert!(matches!(
            admit(&Resolution::TakeLane),
            Admission::Human { .. }
        ));
        assert!(matches!(
            admit(&Resolution::Drop {
                path: String::from("src/main.rs")
            }),
            Admission::Human { .. }
        ));
    }

    #[test]
    fn keeping_both_sides_or_a_reasoned_supersession_goes_to_review() {
        assert_eq!(admit(&Resolution::KeepBoth), Admission::Review);
        assert_eq!(
            admit(&Resolution::Supersede {
                side: Side::Lane,
                reason: String::from("the integration side already carries the rename"),
            }),
            Admission::Review
        );
        assert!(matches!(
            admit(&Resolution::Supersede {
                side: Side::Lane,
                reason: String::from("   "),
            }),
            Admission::Human { .. }
        ));
    }
}
