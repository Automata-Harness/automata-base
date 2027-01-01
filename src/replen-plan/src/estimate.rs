//! The estimate: a deterministic baseline, and a bounded adjustment over it.
//!
//! # Two numbers, and why they are two fields
//!
//! `INDEX.md` section "Size and effort" makes effort a consumer: it selects the
//! brief and the scrutiny, so an estimate that is one number with a comment is
//! an estimate nobody can audit. [`Estimate`] therefore holds the
//! [`Baseline`] and the [`Adjustment`] apart, and neither can be mistaken for
//! the other:
//!
//! - the **baseline** is an algorithm over the item's declared shape - how many
//!   globs it touches, how many items it waits on, and how large and how risky
//!   the closed items with overlapping scope turned out to be. Two runs over the
//!   same item and the same history produce the same baseline, because it reads
//!   nothing else: no clock, no model, no randomness;
//! - the **adjustment** is the optional correction a model asks for, in rungs of
//!   the size and effort ladders, bounded by [`MAX_ADJUSTMENT_STEPS`] and
//!   carrying the reason it gives. It is [`Option`] and the baseline is not,
//!   because the model may have nothing to add and the baseline always exists.
//!
//! The result the item carries is derived from both ([`Estimate::size`],
//! [`Estimate::effort`]) and never stored in this type, so there is no third
//! number for the two to disagree with.
//!
//! # Why the baseline cannot be talked out of its floor
//!
//! A model may lower a size by one rung, and a lowered size lowers the effort
//! floor. [`Estimate::effort`] therefore applies the size first and raises the
//! effort back to the floor of the size it landed on, so no adjustment, however
//! worded, leaves an item under-briefed. The bound and the floor are two
//! independent guards, and both are exercised by the tests.

use crate::replen_core::ItemId;
use serde::{Deserialize, Serialize};

use crate::replen_plan::item::{Glob, ShapeError, WorkItem};
use crate::replen_plan::state::{Effort, ItemState, Size};

/// How many rungs of the ladder a model adjustment may move an estimate.
///
/// One. A model that disagrees with the baseline by more than one rung is
/// disagreeing with the item's declared shape, and the repair for that is an
/// edit to the shape, not a larger adjustment.
pub const MAX_ADJUSTMENT_STEPS: i8 = 1;

/// The deterministic estimate: what the item's declared shape implies.
///
/// Every field is public because this is data a report prints and an event
/// records: a reader has to be able to see *why* the baseline landed where it
/// did, and `scope_globs`, `dependencies` and `similar` are that why.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Baseline {
    /// The size the declared shape implies.
    pub size: Size,
    /// The effort the declared shape implies, never below
    /// [`Effort::floor`] of [`Baseline::size`].
    pub effort: Effort,
    /// How many scope globs the item declares.
    pub scope_globs: usize,
    /// How many items it waits on.
    pub dependencies: usize,
    /// The closed items the baseline borrowed from, in identifier order.
    ///
    /// Empty when nothing similar has closed yet, which is the honest answer for
    /// the first item of a kind.
    pub similar: Vec<ItemId>,
}

/// A model's correction to the baseline, bounded and explained.
///
/// Constructed only through [`Adjustment::new`], which refuses a shift larger
/// than [`MAX_ADJUSTMENT_STEPS`] and a blank reason, so a value of this type is
/// always a legal adjustment. [`Deserialize`] goes through the same constructor:
/// a recorded adjustment read back from an event cannot be out of bounds either.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Adjustment {
    /// Rungs to move the estimate, in `-MAX_ADJUSTMENT_STEPS..=MAX_ADJUSTMENT_STEPS`.
    steps: i8,
    /// Why the model disagrees with the baseline.
    reason: String,
}

impl Adjustment {
    /// A bounded adjustment with the reason for it.
    ///
    /// # Errors
    ///
    /// Returns [`ShapeError`] when `steps` is outside
    /// `-MAX_ADJUSTMENT_STEPS..=MAX_ADJUSTMENT_STEPS`, or when `reason` is
    /// blank.
    pub fn new(steps: i8, reason: impl Into<String>) -> Result<Self, ShapeError> {
        let reason = reason.into();
        if !(-MAX_ADJUSTMENT_STEPS..=MAX_ADJUSTMENT_STEPS).contains(&steps) {
            return Err(ShapeError {
                kind: "estimate adjustment",
                text: steps.to_string(),
                reason: "it moves the estimate more than one rung, and the baseline is what \
                         the declared shape implies",
            });
        }
        if reason.trim().is_empty() {
            return Err(ShapeError {
                kind: "estimate adjustment",
                text: reason,
                reason: "it gives no reason, and an unexplained adjustment is a second guess",
            });
        }
        Ok(Self { steps, reason })
    }

    /// The shift, in rungs of the size and effort ladders.
    #[must_use]
    pub const fn steps(&self) -> i8 {
        self.steps
    }

    /// Why the model disagreed with the baseline.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl<'de> Deserialize<'de> for Adjustment {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Recorded {
            steps: i8,
            reason: String,
        }

        let recorded = Recorded::deserialize(deserializer)?;
        Self::new(recorded.steps, recorded.reason).map_err(serde::de::Error::custom)
    }
}

/// One estimate: the baseline, and the adjustment over it when there is one.
///
/// The two are separate fields, not one number and a comment, so a report can
/// print them apart and a reviewer can see whether the model moved anything at
/// all.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Estimate {
    /// What the declared shape implies.
    pub baseline: Baseline,
    /// The model's correction, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjustment: Option<Adjustment>,
}

impl Estimate {
    /// A baseline with no adjustment: the deterministic answer alone.
    #[must_use]
    pub const fn from_baseline(baseline: Baseline) -> Self {
        Self {
            baseline,
            adjustment: None,
        }
    }

    /// The rungs the adjustment moves the estimate, zero when there is none.
    #[must_use]
    pub fn steps(&self) -> i8 {
        self.adjustment.as_ref().map_or(0, Adjustment::steps)
    }

    /// The size the estimate lands on.
    #[must_use]
    pub fn size(&self) -> Size {
        self.baseline.size.shift(self.steps())
    }

    /// The effort the estimate lands on, never below the floor its size sets.
    ///
    /// The size is applied first because lowering a size lowers the floor: an
    /// adjustment down and an effort that followed it down would leave the item
    /// under-briefed, which is the one thing the effort field exists to prevent.
    #[must_use]
    pub fn effort(&self) -> Effort {
        let floor = Effort::floor(self.size());
        let shifted = self.baseline.effort.shift(self.steps());
        if shifted < floor { floor } else { shifted }
    }
}

/// The baseline for one item, over the history it has to learn from.
///
/// `history` is every item the board holds, including this one: the item itself
/// is excluded here rather than by the caller, because an estimate that counted
/// the item as its own precedent would always agree with itself.
///
/// The rules, in the order they apply:
///
/// 1. **Scope size.** One or two globs is `S`, three or four is `M`, five or six
///    is `L`, seven or more is `XL`. A glob is a claim about a region of the
///    tree, and a change that names seven regions is not a small one.
/// 2. **Historical similar items.** A closed item whose scope overlaps this
///    item's raises the size to its own, because the same files cost the same
///    again. It never lowers the size: a small item next to a large one is a
///    small item, but a large item next to a small one is still large.
/// 3. **Risk.** The effort starts at the floor of the size, is raised to the
///    highest effort among those similar items, because risk travels with the
///    files rather than with the count of them.
/// 4. **Dependency count.** Every third dependency raises the effort by one
///    rung, capped at [`Effort::Max`]: a dependency is an integration point, and
///    integration is where a mechanical change stops being mechanical.
#[must_use]
pub fn baseline<'a>(item: &WorkItem, history: impl IntoIterator<Item = &'a WorkItem>) -> Baseline {
    let similar = similar_items(item, history);

    let from_scope = size_from_scope(item.scope.len());
    let from_history = similar.iter().map(|past| past.size).max();
    let size = match from_history {
        Some(larger) if larger > from_scope => larger,
        _ => from_scope,
    };

    let mut effort = Effort::floor(size);
    if let Some(riskiest) = similar.iter().map(|past| past.effort).max()
        && riskiest > effort
    {
        effort = riskiest;
    }
    let rungs = i8::try_from(item.deps.len() / 3).unwrap_or(i8::MAX);
    let effort = effort.shift(rungs);

    Baseline {
        size,
        effort,
        scope_globs: item.scope.len(),
        dependencies: item.deps.len(),
        similar: similar.iter().map(|past| past.id).collect(),
    }
}

/// The size a number of scope globs implies.
const fn size_from_scope(globs: usize) -> Size {
    match globs {
        0..=2 => Size::S,
        3..=4 => Size::M,
        5..=6 => Size::L,
        _ => Size::Xl,
    }
}

/// The closed items whose scope overlaps this one, in identifier order.
///
/// Sorted and deduplicated so the baseline is a function of the history and not
/// of the order the caller happened to hand it over.
fn similar_items<'a>(
    item: &WorkItem,
    history: impl IntoIterator<Item = &'a WorkItem>,
) -> Vec<&'a WorkItem> {
    let mut similar: Vec<&WorkItem> = history
        .into_iter()
        .filter(|past| past.id != item.id)
        .filter(|past| past.state == ItemState::Closed)
        .filter(|past| {
            past.scope
                .iter()
                .any(|theirs| item.scope.iter().any(|ours| overlaps(ours, theirs)))
        })
        .collect();
    similar.sort_by_key(|past| past.id);
    similar.dedup_by_key(|past| past.id);
    similar
}

/// Whether two scope globs name overlapping regions of the tree.
///
/// A trailing `/**` is stripped and the remainder is compared as a path prefix,
/// so `crates/replen-plan/**` overlaps `crates/replen-plan/src/item.rs` and does not
/// overlap `crates/replen-orchestrator/**`. This is deliberately narrower than the
/// scheduler's collision question (A6.8): it only has to be deterministic and
/// to say "the same files" for an estimate to borrow from.
fn overlaps(one: &Glob, other: &Glob) -> bool {
    let one = one.as_str().trim_end_matches("/**");
    let other = other.as_str().trim_end_matches("/**");
    if one == other {
        return true;
    }
    let nested = |outer: &str, inner: &str| {
        inner.starts_with(outer) && inner.as_bytes().get(outer.len()) == Some(&b'/')
    };
    nested(one, other) || nested(other, one)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob(text: &str) -> Glob {
        match Glob::parse(text) {
            Ok(glob) => glob,
            Err(error) => panic!("`{text}` should parse: {error}"),
        }
    }

    #[test]
    fn a_scope_overlap_is_a_path_prefix() {
        let whole_crate = glob("crates/replen-plan/**");
        let one_file = glob("crates/replen-plan/src/item.rs");
        let another_crate = glob("crates/replen-orchestrator/**");
        let sibling_name = glob("crates/replen-planner/**");
        assert!(overlaps(&whole_crate, &one_file));
        assert!(overlaps(&one_file, &whole_crate));
        assert!(!overlaps(&whole_crate, &another_crate));
        assert!(
            !overlaps(&whole_crate, &sibling_name),
            "a prefix is a path component, not a string prefix"
        );
    }

    #[test]
    fn the_scope_size_ladder_is_fixed() {
        assert_eq!(size_from_scope(0), Size::S);
        assert_eq!(size_from_scope(2), Size::S);
        assert_eq!(size_from_scope(3), Size::M);
        assert_eq!(size_from_scope(4), Size::M);
        assert_eq!(size_from_scope(5), Size::L);
        assert_eq!(size_from_scope(6), Size::L);
        assert_eq!(size_from_scope(7), Size::Xl);
    }

    #[test]
    fn an_adjustment_is_bounded_and_explained() {
        assert!(Adjustment::new(1, "the plan under-counts the migration").is_ok());
        assert!(Adjustment::new(-1, "it is one file").is_ok());
        assert!(Adjustment::new(0, "the baseline is right").is_ok());
        assert!(Adjustment::new(2, "twice as big").is_err());
        assert!(Adjustment::new(-2, "half").is_err());
        assert!(Adjustment::new(1, "   ").is_err());
    }

    #[test]
    fn a_lowered_size_does_not_lower_the_floor() {
        let estimate = Estimate {
            baseline: Baseline {
                size: Size::L,
                effort: Effort::High,
                scope_globs: 5,
                dependencies: 0,
                similar: Vec::new(),
            },
            adjustment: Adjustment::new(-1, "the fifth glob is a manifest line").ok(),
        };
        assert_eq!(estimate.size(), Size::M);
        assert_eq!(estimate.effort(), Effort::Medium);
        assert!(estimate.effort() >= Effort::floor(estimate.size()));
    }

    #[test]
    fn the_shift_is_clamped_at_both_ends() {
        assert_eq!(Size::S.shift(-3), Size::S);
        assert_eq!(Size::Xl.shift(3), Size::Xl);
        assert_eq!(Size::M.shift(1), Size::L);
        assert_eq!(Effort::Low.shift(-1), Effort::Low);
        assert_eq!(Effort::Max.shift(1), Effort::Max);
        assert_eq!(Effort::Low.shift(1), Effort::Medium);
    }
}
