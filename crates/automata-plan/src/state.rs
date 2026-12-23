//! The four states, the detail that lives in fields, and the vocabularies
//! around them.
//!
//! `INDEX.md` section "Item states" is the authority, and this module is that
//! table made into types:
//!
//! | State | Meaning |
//! |---|---|
//! | [`ItemState::Open`] | not being worked on; may or may not be ready |
//! | [`ItemState::InProgress`] | an implementer holds the worktree |
//! | [`ItemState::InReview`] | a reviewer holds a frozen commit |
//! | [`ItemState::Closed`] | finished; [`Outcome`] says how |
//!
//! There is no fifth state and there is no `ready` state. Readiness is
//! [`crate::Readiness`], computed from the dependencies every time it is asked
//! for. A stored `ready` would be a cache that goes stale the moment a
//! dependency changes, and a board that reports a stale ready is worse than a
//! board that reports nothing.
//!
//! # Why the vocabularies are closed enums
//!
//! A state, an outcome, a verdict, a size, an effort, a role and a model
//! criterion are each a fixed list the harness owns. Modelling them as
//! [`String`] would let a hand-edited plan introduce a state nobody
//! transitions from; modelling them as enums makes the unknown value a
//! [`VocabularyError`] at the boundary, which is the earliest place it can be
//! refused.

use core::fmt;
use core::str::FromStr;

use automata_core::ItemId;

/// Why a value is not a member of one of the closed vocabularies.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VocabularyError {
    /// What kind of value was expected, such as `item state`.
    pub kind: &'static str,
    /// The text that was offered.
    pub text: String,
    /// The accepted spellings, comma separated and hand-written so the message
    /// reads like prose rather than like a `Debug` dump.
    pub expected: &'static str,
}

impl fmt::Display for VocabularyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a {}: expected {}",
            self.text, self.kind, self.expected
        )
    }
}

impl std::error::Error for VocabularyError {}

/// Declare a closed vocabulary: an enum, its spellings, and the parsers around
/// them.
///
/// The spellings are the on-disk ones, so the same text works in a plan export,
/// in a board file and on a command line. `serde` renames each variant to its
/// spelling, which is what makes an unknown value in a hand-edited TOML file a
/// deserialization error instead of a silently preserved string.
macro_rules! vocabulary {
    (
        $(#[$meta:meta])*
        $name:ident,
        kind = $kind:literal,
        expected = $expected:literal,
        {
            $( $(#[$variant_meta:meta])* $variant:ident = $text:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug,
            serde::Serialize, serde::Deserialize,
        )]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                #[serde(rename = $text)]
                $variant,
            )+
        }

        impl $name {
            /// Every value, in the order the design lists them.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The on-disk and on-wire spelling.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            /// Parse a spelling, refusing anything outside the vocabulary.
            ///
            /// # Errors
            ///
            /// Returns [`crate::state::VocabularyError`] when `text` is none of
            /// the spellings this type defines.
            pub fn parse(text: &str) -> Result<Self, $crate::state::VocabularyError> {
                match text {
                    $($text => Ok($name::$variant),)+
                    _ => Err($crate::state::VocabularyError {
                        kind: $kind,
                        text: text.to_owned(),
                        expected: $expected,
                    }),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = $crate::state::VocabularyError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::parse(text)
            }
        }
    };
}

// The macro is used by `item.rs` as well, so it is re-exported at crate
// visibility instead of relying on `#[macro_use]` ordering.
pub(crate) use vocabulary;

vocabulary!(
    /// The state of one work item.
    ///
    /// Exactly four. Readiness is not one of them: see [`crate::Readiness`].
    ItemState,
    kind = "item state",
    expected = "open, in-progress, in-review or closed",
    {
        /// Not being worked on; may or may not be ready.
        Open = "open",
        /// An implementer holds the worktree.
        InProgress = "in-progress",
        /// A reviewer holds a frozen commit; the verdict is pending or passed.
        InReview = "in-review",
        /// Finished; the outcome says how.
        Closed = "closed",
    }
);

impl ItemState {
    /// Whether the item can no longer be worked on.
    ///
    /// Closed is the only terminal state, and it is terminal for the *item*,
    /// not for the plan: a closed item may still be superseded by a link, which
    /// is why nothing here deletes anything.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, ItemState::Closed)
    }

    /// Whether the item holds a lane, and therefore needs a worktree.
    #[must_use]
    pub const fn holds_a_lane(self) -> bool {
        matches!(self, ItemState::InProgress)
    }
}

vocabulary!(
    /// The reviewer's answer on an item in review.
    ///
    /// Only `pass` is a value. A failing review is not stored as a verdict: it
    /// returns the item to `in-progress` with the findings that caused it, so
    /// the board cannot be read as "in review, verdict fail" - a combination
    /// that would have no meaning and no transition out of it.
    Verdict,
    kind = "verdict",
    expected = "pass",
    {
        /// The frozen commit passed the review.
        Pass = "pass",
    }
);

vocabulary!(
    /// How a closed item finished.
    Outcome,
    kind = "outcome",
    expected = "done, cancelled or superseded",
    {
        /// Merged after a passing verdict and a green gate.
        Done = "done",
        /// Withdrawn before or during work; nothing landed.
        Cancelled = "cancelled",
        /// Replaced by another item, named by `superseded_by`.
        Superseded = "superseded",
    }
);

impl Outcome {
    /// Whether an item closed this way satisfies the items that depend on it.
    ///
    /// Only `done` does. A cancelled or superseded dependency withdrew its
    /// premise, so its dependents are blocked and the plan must be amended:
    /// silently unblocking them would ship work whose premise is gone.
    #[must_use]
    pub const fn satisfies_dependents(self) -> bool {
        matches!(self, Outcome::Done)
    }
}

vocabulary!(
    /// The weight of an item, which is what a wave is budgeted in.
    ///
    /// `S`=1, `M`=2, `L`=4, `XL`=6. A wave is capped at weight 8 per lane; the
    /// cap is the scheduler's rule (A6.8), and the weights are the plan's,
    /// because a weight is part of what an item declares about itself.
    Size,
    kind = "size",
    expected = "s, m, l or xl",
    {
        /// Small: mechanical, one file, no design.
        S = "s",
        /// Medium: a few files, some design judgement.
        M = "m",
        /// Large: a subsystem, real invariants.
        L = "l",
        /// Extra large: a boundary or a determinism claim.
        Xl = "xl",
    }
);

impl Size {
    /// The weight this size contributes to a wave.
    #[must_use]
    pub const fn weight(self) -> u8 {
        match self {
            Size::S => 1,
            Size::M => 2,
            Size::L => 4,
            Size::Xl => 6,
        }
    }

    /// The size `steps` rungs up the ladder, or down when negative, clamped at
    /// both ends.
    ///
    /// The ladder is [`Size::ALL`] in the order the design lists it, so a shift
    /// is index arithmetic over a fixed list: the same input and the same steps
    /// always land on the same size, which is what makes an estimate
    /// reproducible.
    #[must_use]
    pub fn shift(self, steps: i8) -> Self {
        shift(Size::ALL, self, steps)
    }
}

/// Move `value` along a closed ladder, clamping at both ends.
///
/// Shared by [`Size::shift`] and [`Effort::shift`] so the two ladders cannot
/// disagree about what a step is. An empty ladder, which cannot happen for
/// either of them, returns the value rather than panicking: a total function is
/// cheaper to reason about than an invariant nobody checks.
fn shift<T: Copy + PartialEq>(ladder: &[T], value: T, steps: i8) -> T {
    let Some(last) = ladder.len().checked_sub(1) else {
        return value;
    };
    let index = ladder.iter().position(|rung| *rung == value).unwrap_or(0);
    let moved = index.saturating_add_signed(isize::from(steps)).min(last);
    ladder.get(moved).copied().unwrap_or(value)
}

vocabulary!(
    /// The risk an item carries, which selects its brief and its scrutiny.
    ///
    /// Effort is risk, not size: a large item whose mistakes are loud is `high`,
    /// and a small item whose failure is silent is `max`. The ordering is the
    /// escalation order, so `effort >= Effort::floor(size)` is the check that an
    /// item has not been under-briefed.
    Effort,
    kind = "effort",
    expected = "low, medium, high or max",
    {
        /// Mechanical; the spec leaves no judgement.
        Low = "low",
        /// Some design judgement; mistakes are recoverable.
        Medium = "medium",
        /// Real invariants; a wrong implementation is caught in review.
        High = "high",
        /// Failure is silent and expensive: a boundary, a determinism claim, a
        /// state machine.
        Max = "max",
    }
);

impl Effort {
    /// The lowest effort an item of this size may declare.
    ///
    /// From `INDEX.md`: `S` is `low`, `M` is `medium`, `L` is `high`, `XL` is
    /// `max`. Risk raises it above the floor; nothing lowers it.
    #[must_use]
    pub const fn floor(size: Size) -> Self {
        match size {
            Size::S => Effort::Low,
            Size::M => Effort::Medium,
            Size::L => Effort::High,
            Size::Xl => Effort::Max,
        }
    }

    /// The effort `steps` rungs up the escalation order, or down when negative,
    /// clamped at both ends.
    ///
    /// A caller that lowers an effort is responsible for the floor: an estimate
    /// applies its size first and then raises the effort back to
    /// [`Effort::floor`] of the size it landed on, so no shift can leave an item
    /// under-briefed.
    #[must_use]
    pub fn shift(self, steps: i8) -> Self {
        shift(Effort::ALL, self, steps)
    }
}

vocabulary!(
    /// What kind of work an item is.
    ///
    /// Orthogonal to [`ItemState`]: a `fix` and an `implement` move through the
    /// same four states, and a kind never appears in a transition. What the kind
    /// decides is the *brief* and the *evidence* - a `fix` is proven by a
    /// mutation that reddens, an `implement` by a test that fails without it, a
    /// `docs` item by the document and a check that reads it - and whether an
    /// implementer may take the lane at all, which is [`Kind::may_write`].
    ///
    /// Every item on this board was an `implement` before the field existed,
    /// which is why the document default is `implement`: the default is the
    /// history, not a guess about the item. A board that treats all seven as
    /// implementations is a board whose stated evidence keeps not matching the
    /// work, and a reviewer keeps finding it.
    Kind,
    kind = "item kind",
    expected = "implement, fix, test, docs, audit, conflict or migrate",
    {
        /// New behaviour, proven by tests that fail without it.
        Implement = "implement",
        /// A defect in code that already merged, proven by a mutation that
        /// reddens or a repro that stops failing.
        Fix = "fix",
        /// Coverage of a property that already exists, proven by the mutation
        /// the new test catches.
        Test = "test",
        /// A document that is wrong, proven by the document and a check that
        /// reads it.
        Docs = "docs",
        /// Verify work that already landed; the product is a verdict.
        Audit = "audit",
        /// A merge that did not apply; the product is the resolution and a
        /// green gate on the merged tree.
        Conflict = "conflict",
        /// A schema or format change, proven by the old and the new both
        /// remaining readable.
        Migrate = "migrate",
    }
);

impl Kind {
    /// Whether an item of this kind writes anything.
    ///
    /// An `audit` writes nothing: its product is a verdict, and its evidence is
    /// a mutation against work that already landed. So it cannot be scheduled
    /// for [`Role::Implementer`], and [`crate::validate()`] refuses it rather than
    /// dispatching a lane whose only allowed change is none.
    #[must_use]
    pub const fn may_write(self) -> bool {
        !matches!(self, Kind::Audit)
    }
}

vocabulary!(
    /// Who acts.
    ///
    /// The authority table is `SPEC.md` section 10, and the two predicates
    /// below are that table: an actor that tries the half of the work it does
    /// not own is refused, not warned about.
    ///
    /// The vocabulary is the plan's, not the event log's. `automata-events` names
    /// actors as `user`, `system`, `daemon`, `model:<id>` and `tool:<name>`,
    /// which answers "what kind of thing acted"; a plan event has to answer
    /// "which role acted", because that is what the authority check reads.
    /// Mapping one to the other is the job of the item that turns these events
    /// into log payloads, and it is a total mapping: `Human` is `user`, and the
    /// five agent roles are `model:<id>` or `system` according to the caller.
    Role,
    kind = "role",
    expected = "coordinator, plan, orchestrator, implementer, reviewer or human",
    {
        /// Merges only; drives transitions; never mutates content.
        Coordinator = "coordinator",
        /// Owns the content; never drives a transition.
        Plan = "plan",
        /// Drives transitions; never mutates content.
        Orchestrator = "orchestrator",
        /// Holds one worktree; may propose content and transitions.
        Implementer = "implementer",
        /// Reads a frozen commit; may propose findings.
        Reviewer = "reviewer",
        /// The owner: may do both.
        Human = "human",
    }
);

impl Role {
    /// Whether this role may change what an item says.
    ///
    /// Only the Plan agent and the human own the content. An implementer or a
    /// reviewer may *propose* a change - that is what a report and a finding
    /// are - but a proposal is not a mutation, and the store refuses the
    /// mutation when it comes from them.
    #[must_use]
    pub const fn may_mutate_content(self) -> bool {
        matches!(self, Role::Plan | Role::Human)
    }

    /// Whether this role may move an item between states.
    ///
    /// The Orchestrator owns the transitions, the coordinator records them, and
    /// the human may do anything. The Plan agent owns the content and
    /// deliberately cannot move an item: a plan that could start its own items
    /// would be scheduling itself.
    #[must_use]
    pub const fn may_drive_transition(self) -> bool {
        matches!(self, Role::Orchestrator | Role::Coordinator | Role::Human)
    }
}

vocabulary!(
    /// Who created an item.
    ///
    /// This is provenance, not authority: [`Role`] says who may act on an item
    /// now, and `Creator` says who wrote it in the first place. The two are
    /// different facts and the difference is load-bearing - the Plan agent
    /// records the creation of an item the owner wrote, and the orchestrator's
    /// human gates are defined in terms of who wrote it.
    ///
    /// It lives on the item rather than in the caller's situation because a
    /// caller that forgets it cancels the owner's work without asking. The
    /// store carries the fact, so no caller has to remember it.
    Creator,
    kind = "item creator",
    expected = "plan, user or imported",
    {
        /// The Plan agent wrote it, from the schedule or a gap report.
        Plan = "plan",
        /// The owner wrote it.
        User = "user",
        /// It came from outside the board: a tracker, a handoff, a document.
        Imported = "imported",
    }
);

impl Creator {
    /// Whether cancelling an item with this provenance needs the owner's answer
    /// first.
    ///
    /// Only an item the plan wrote may be withdrawn without asking. An item the
    /// owner wrote, and an item imported from somewhere the board does not own,
    /// both belong to somebody else, and a cancellation is the plan deciding
    /// that somebody else's work is over.
    #[must_use]
    pub const fn needs_owner_to_cancel(self) -> bool {
        !matches!(self, Creator::Plan)
    }
}

/// Why an item that is not in progress cannot be dispatched.
///
/// This is a derived answer, never a stored one: [`crate::Plan::readiness`]
/// recomputes it from the dependencies and from the item's own `blocked_by`
/// note every time it is asked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Readiness {
    /// Dependencies done, no declared block: the item may be dispatched.
    Ready,
    /// The item is not open, so there is nothing to dispatch.
    NotOpen {
        /// The state it is in.
        state: ItemState,
    },
    /// The item is open and something stops it.
    Blocked {
        /// What stops it.
        reason: Block,
    },
}

impl Readiness {
    /// Whether the item may be dispatched now.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Readiness::Ready)
    }

    /// The block, when there is one.
    #[must_use]
    pub const fn block(&self) -> Option<&Block> {
        match self {
            Readiness::Blocked { reason } => Some(reason),
            Readiness::Ready | Readiness::NotOpen { .. } => None,
        }
    }
}

impl fmt::Display for Readiness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Readiness::Ready => f.write_str("ready"),
            Readiness::NotOpen { state } => write!(f, "not open ({state})"),
            Readiness::Blocked { reason } => write!(f, "blocked: {reason}"),
        }
    }
}

/// What stops an open item from being dispatched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Block {
    /// A dependency is not closed yet.
    OpenDependency {
        /// The dependency.
        item: ItemId,
    },
    /// A dependency closed as cancelled or superseded, so the premise of this
    /// item was withdrawn and the plan must be amended before it runs.
    WithdrawnDependency {
        /// The dependency.
        item: ItemId,
        /// How it closed.
        outcome: Outcome,
    },
    /// The item carries a `blocked_by` note: an open dependency, a withdrawn
    /// dependency, or a missing decision, written down by whoever knows.
    Declared {
        /// The note, verbatim.
        reason: String,
    },
    /// A dependency is closed and does not say how, so readiness cannot be
    /// decided. This is a validation failure, and it is reported as its own
    /// block rather than guessed at.
    UnrecordedOutcome {
        /// The dependency.
        item: ItemId,
    },
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Block::OpenDependency { item } => write!(f, "waiting on {item}"),
            Block::WithdrawnDependency { item, outcome } => write!(
                f,
                "{item} closed as {outcome}: the plan must be amended before this runs"
            ),
            Block::Declared { reason } => write!(f, "{reason}"),
            Block::UnrecordedOutcome { item } => write!(
                f,
                "{item} is closed and does not say how, so it cannot be counted as done"
            ),
        }
    }
}

/// Which kind of block stops an item, without the item it names.
///
/// A [`Block`] carries an item and sometimes a sentence, so it cannot be a
/// filter: the caller that asks "what is blocked, and why" wants the *class* of
/// reason, not one particular dependency. This is that class, and it is derived
/// from the block rather than stored beside it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum BlockKind {
    /// A dependency is not closed yet.
    OpenDependency,
    /// A dependency closed as cancelled or superseded.
    WithdrawnDependency,
    /// The item carries a `blocked_by` note.
    Declared,
    /// A dependency is closed and does not say how.
    UnrecordedOutcome,
}

impl BlockKind {
    /// Every kind, in the order the block types are declared.
    pub const ALL: &'static [BlockKind] = &[
        BlockKind::OpenDependency,
        BlockKind::WithdrawnDependency,
        BlockKind::Declared,
        BlockKind::UnrecordedOutcome,
    ];

    /// The one-line name, as a filter spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            BlockKind::OpenDependency => "open-dependency",
            BlockKind::WithdrawnDependency => "withdrawn-dependency",
            BlockKind::Declared => "declared",
            BlockKind::UnrecordedOutcome => "unrecorded-outcome",
        }
    }
}

impl fmt::Display for BlockKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Block {
    /// The kind of block this is, for a filter that has no item to compare.
    #[must_use]
    pub const fn kind(&self) -> BlockKind {
        match self {
            Block::OpenDependency { .. } => BlockKind::OpenDependency,
            Block::WithdrawnDependency { .. } => BlockKind::WithdrawnDependency,
            Block::Declared { .. } => BlockKind::Declared,
            Block::UnrecordedOutcome { .. } => BlockKind::UnrecordedOutcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_vocabulary_is_exactly_four() -> Result<(), VocabularyError> {
        assert_eq!(ItemState::ALL.len(), 4);
        for state in ItemState::ALL {
            assert_eq!(ItemState::parse(state.as_str()), Ok(*state));
            assert_eq!(state.to_string(), state.as_str());
        }
        assert!(ItemState::parse("ready").is_err());
        assert!(ItemState::parse("done").is_err());
        Ok(())
    }

    #[test]
    fn only_done_satisfies_a_dependency() {
        assert!(Outcome::Done.satisfies_dependents());
        assert!(!Outcome::Cancelled.satisfies_dependents());
        assert!(!Outcome::Superseded.satisfies_dependents());
    }

    #[test]
    fn the_effort_floor_follows_the_size() {
        assert_eq!(Effort::floor(Size::S), Effort::Low);
        assert_eq!(Effort::floor(Size::M), Effort::Medium);
        assert_eq!(Effort::floor(Size::L), Effort::High);
        assert_eq!(Effort::floor(Size::Xl), Effort::Max);
    }

    #[test]
    fn the_weights_are_the_ones_the_wave_cap_counts() {
        assert_eq!(Size::S.weight(), 1);
        assert_eq!(Size::M.weight(), 2);
        assert_eq!(Size::L.weight(), 4);
        assert_eq!(Size::Xl.weight(), 6);
    }

    #[test]
    fn the_authority_table_is_the_spec_table() {
        assert!(Role::Plan.may_mutate_content());
        assert!(!Role::Plan.may_drive_transition());
        assert!(!Role::Orchestrator.may_mutate_content());
        assert!(Role::Orchestrator.may_drive_transition());
        assert!(!Role::Coordinator.may_mutate_content());
        assert!(Role::Coordinator.may_drive_transition());
        assert!(Role::Human.may_mutate_content());
        assert!(Role::Human.may_drive_transition());
        assert!(!Role::Implementer.may_mutate_content());
        assert!(!Role::Implementer.may_drive_transition());
        assert!(!Role::Reviewer.may_mutate_content());
        assert!(!Role::Reviewer.may_drive_transition());
    }

    #[test]
    fn a_verdict_has_one_value() -> Result<(), VocabularyError> {
        assert_eq!(Verdict::ALL.len(), 1);
        assert_eq!(Verdict::parse("pass"), Ok(Verdict::Pass));
        assert!(Verdict::parse("fail").is_err());
        Ok(())
    }

    #[test]
    fn an_unknown_spelling_names_the_vocabulary() {
        let error = Size::parse("xxl").err();
        assert_eq!(
            error,
            Some(VocabularyError {
                kind: "size",
                text: String::from("xxl"),
                expected: "s, m, l or xl",
            })
        );
    }
}
