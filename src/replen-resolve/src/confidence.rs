//! The confidence ladder, and the one direction it may move.
//!
//! # Why a rank, and not `Ord`
//!
//! [`crate::replen_graph::Confidence`] derives `Ord` in *declaration* order, which is
//! strongest first: `Exact < Resolved < Heuristic < Unresolved`. So
//! `Ord::min` on it returns the **strongest** of two values, which is the exact
//! opposite of what "never upgrade" needs. Any code that reached for
//! `min` would silently promote a heuristic edge to resolved and look correct
//! while doing it. [`rank`] exists so that the comparison is written down once,
//! in the direction a weakening rule requires, and [`meet`] is the only
//! combining function this crate uses.
//!
//! # The top rung is not available here
//!
//! `exact` comes only from a SCIP index. It is not a value this module can
//! produce, because [`crate::replen_graph::ApproximateConfidence`] has three variants and
//! `exact` is not one of them. [`CEILING`] is the strongest confidence a
//! resolver may claim, and the graph's schema says the same thing in SQL.

use crate::replen_graph::ApproximateConfidence;

/// Every confidence an approximate producer can claim, strongest first.
///
/// The list is written out rather than derived from `ApproximateConfidence`,
/// which carries no `ALL` of its own, so a fourth variant would have to be
/// added here deliberately - and a fourth variant is a change to the lattice,
/// not an edit to a match.
pub const ALL: [ApproximateConfidence; 3] = [
    ApproximateConfidence::Resolved,
    ApproximateConfidence::Heuristic,
    ApproximateConfidence::Unresolved,
];

/// The strongest confidence this crate may ever produce.
///
/// A resolver edge is at best `resolved`: a unique name confirmed by a
/// deterministic rule. `exact` is a compiler's answer and the precise tier's to
/// give (ADR-0007, decision 5).
pub const CEILING: ApproximateConfidence = ApproximateConfidence::Resolved;

/// Where a confidence sits on the ladder: `0` is a reference with no target,
/// `2` is a unique name a deterministic rule confirmed.
///
/// Higher is stronger, which is the direction every rule in this crate needs:
/// [`meet`] keeps the smaller rank, and [`within`] asks whether one rank is at
/// most another.
#[must_use]
pub const fn rank(confidence: ApproximateConfidence) -> u8 {
    match confidence {
        ApproximateConfidence::Unresolved => 0,
        ApproximateConfidence::Heuristic => 1,
        ApproximateConfidence::Resolved => 2,
    }
}

/// The weaker of two confidences.
///
/// This is the meet of the lattice: idempotent, commutative and associative,
/// and never stronger than either argument. It is the only way two confidences
/// are combined here, so "confidence never moves up" is one function a reader
/// can check rather than a property of every call site.
#[must_use]
pub const fn meet(
    left: ApproximateConfidence,
    right: ApproximateConfidence,
) -> ApproximateConfidence {
    if rank(left) <= rank(right) {
        left
    } else {
        right
    }
}

/// Whether `candidate` is no stronger than `ceiling`.
///
/// The question a resolution asks before it reports anything: a rule that would
/// claim `resolved` over a reference its producer capped at `heuristic` must
/// answer with `heuristic`, and this is the test that says so.
#[must_use]
pub const fn within(candidate: ApproximateConfidence, ceiling: ApproximateConfidence) -> bool {
    rank(candidate) <= rank(ceiling)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meet_never_strengthens_either_side() {
        for left in ALL {
            for right in ALL {
                let joined = meet(left, right);
                assert!(
                    rank(joined) <= rank(left),
                    "meet({left}, {right}) = {joined} is stronger than its left side"
                );
                assert!(
                    rank(joined) <= rank(right),
                    "meet({left}, {right}) = {joined} is stronger than its right side"
                );
            }
        }
    }

    #[test]
    fn the_meet_is_a_lattice() {
        for left in ALL {
            assert_eq!(meet(left, left), left, "meet is not idempotent");
            for right in ALL {
                assert_eq!(
                    meet(left, right),
                    meet(right, left),
                    "meet is not commutative"
                );
                for third in ALL {
                    assert_eq!(
                        meet(meet(left, right), third),
                        meet(left, meet(right, third)),
                        "meet is not associative"
                    );
                }
            }
        }
    }

    #[test]
    fn the_ceiling_is_the_strongest_claim_available() {
        assert_eq!(CEILING, ApproximateConfidence::Resolved);
        assert_eq!(rank(CEILING), 2);
        for confidence in ALL {
            assert!(
                within(confidence, CEILING),
                "{confidence} is above the ceiling"
            );
            assert_eq!(meet(CEILING, confidence), confidence);
        }
    }

    #[test]
    fn the_rank_runs_against_the_derived_order() {
        // `Confidence` derives `Ord` strongest-first, so `min` would promote.
        // The rank must be the other way round, and this is the assertion that
        // notices if someone "simplifies" one into the other.
        assert!(crate::replen_graph::Confidence::Exact < crate::replen_graph::Confidence::Resolved);
        assert!(rank(ApproximateConfidence::Resolved) > rank(ApproximateConfidence::Heuristic));
        assert!(rank(ApproximateConfidence::Heuristic) > rank(ApproximateConfidence::Unresolved));
        assert_eq!(
            meet(
                ApproximateConfidence::Heuristic,
                ApproximateConfidence::Resolved
            ),
            ApproximateConfidence::Heuristic
        );
    }
}
