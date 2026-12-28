//! Why the ledger refused: a reservation, a grant, a weight set or a pool.
//!
//! A refusal is data, not a sentence. `INDEX.md` is explicit that "a refusal is
//! a typed code with a hint", and a caller cannot work around what it can
//! pattern-match, so every variant carries a stable [`BudgetError::code`] and a
//! [`std::fmt::Display`] that says what to do about it.
//!
//! The variants fall into two groups, and the difference is the difference
//! between "not now" and "never as asked":
//!
//! - [`BudgetError::Insufficient`] and [`BudgetError::GrantExceedsParent`] are
//!   the pool and the parent saying "not at this size". Nothing has changed;
//!   the same call with a smaller amount is admitted, which is exactly what the
//!   scheduler needs when it retries with a cheaper model.
//! - [`BudgetError::UnknownReservation`], [`BudgetError::ZeroReservation`] and
//!   the configuration variants are bugs in the caller or in the deployment:
//!   the same call will fail the same way forever, and the fix is upstream.
//!
//! There is no variant for an overrun. An overrun is not a refusal: the spend
//! happened, and refusing to record it would be the one outcome an audit cannot
//! tolerate. See [`crate::Ledger::settle`].

use core::fmt;

use crate::ledger::ReservationId;

/// Why the ledger refused an operation.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BudgetError {
    /// The reservation is larger than what the pool can still promise.
    ///
    /// The pool is untouched: a failed reservation is not a partial one.
    Insufficient {
        /// The weighted tokens the caller asked to reserve.
        requested: u64,
        /// The weighted tokens the pool could still promise, which is the
        /// amount the same call would be admitted at.
        available: u64,
    },
    /// A reservation of nothing is not a reservation.
    ///
    /// Admitting it would mint a live reservation that holds no credits, and
    /// every accounting question about it would have an answer that means
    /// nothing.
    ZeroReservation,
    /// The ledger has no live reservation under that identifier.
    ///
    /// Either the reservation belongs to another ledger, or it was already
    /// settled or released. A [`crate::Reservation`] is consumed by settling,
    /// so the second case is a caller that kept a copy of the identifier.
    UnknownReservation {
        /// The identifier that was offered.
        reservation: ReservationId,
    },
    /// A child grant is larger than what the parent has left to give.
    ///
    /// This is the rule that makes a child unable to widen the pool: a grant
    /// moves credits inside a parent's reservation, so it can never be larger
    /// than the parent's outstanding amount.
    GrantExceedsParent {
        /// The parent reservation.
        parent: ReservationId,
        /// What the child asked for.
        requested: u64,
        /// What the parent has left.
        outstanding: u64,
    },
    /// A spend that names nobody is not attributable.
    AttributionIncomplete {
        /// The field that was missing or blank.
        field: &'static str,
    },
    /// A weight of zero would make a whole class of token free.
    WeightNotPositive {
        /// The class whose weight was zero.
        class: &'static str,
    },
    /// A weight set contradicts the ordering `SPEC.md` section 6 requires.
    WeightOutOfOrder {
        /// The class whose weight broke the ordering.
        class: &'static str,
        /// The weight it was given.
        weight: u64,
        /// The fresh-input weight it was compared against.
        fresh_input: u64,
    },
    /// A pool dimension of zero admits nothing, so it is not a pool.
    PoolNotPositive {
        /// The dimension that was zero.
        field: &'static str,
    },
    /// The pool's size in weighted tokens does not fit in a `u64`.
    ///
    /// Refused rather than saturated: a pool that silently becomes
    /// `u64::MAX` credits is a budget nobody set.
    PoolOverflow {
        /// The credits the configuration named.
        credits: u64,
        /// The weighted tokens one credit was said to buy.
        tokens_per_credit: u64,
    },
}

impl BudgetError {
    /// The stable code a report, a log line and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            BudgetError::Insufficient { .. } => "insufficient",
            BudgetError::ZeroReservation => "zero-reservation",
            BudgetError::UnknownReservation { .. } => "unknown-reservation",
            BudgetError::GrantExceedsParent { .. } => "grant-exceeds-parent",
            BudgetError::AttributionIncomplete { .. } => "attribution-incomplete",
            BudgetError::WeightNotPositive { .. } => "weight-not-positive",
            BudgetError::WeightOutOfOrder { .. } => "weight-out-of-order",
            BudgetError::PoolNotPositive { .. } => "pool-not-positive",
            BudgetError::PoolOverflow { .. } => "pool-overflow",
        }
    }
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BudgetError::Insufficient {
                requested,
                available,
            } => write!(
                f,
                "cannot reserve {requested} weighted tokens: the pool can still promise \
                 {available}; nothing was reserved, so the same call at {available} or less \
                 is admitted"
            ),
            BudgetError::ZeroReservation => {
                f.write_str("a reservation must be for at least one weighted token")
            }
            BudgetError::UnknownReservation { reservation } => write!(
                f,
                "reservation {reservation} is not live in this ledger: it was settled or \
                 released already, or it belongs to another ledger"
            ),
            BudgetError::GrantExceedsParent {
                parent,
                requested,
                outstanding,
            } => write!(
                f,
                "cannot grant {requested} weighted tokens from {parent}: the parent has \
                 {outstanding} left; a grant moves credits inside the parent's reservation \
                 and cannot widen the pool"
            ),
            BudgetError::AttributionIncomplete { field } => write!(
                f,
                "every spend is attributable, and `{field}` was missing or blank"
            ),
            BudgetError::WeightNotPositive { class } => write!(
                f,
                "the weight for `{class}` is zero, which would make that class of token \
                 free; every class must cost something"
            ),
            BudgetError::WeightOutOfOrder {
                class,
                weight,
                fresh_input,
            } => write!(
                f,
                "the weight for `{class}` is {weight}, against {fresh_input} for fresh \
                 input: SPEC.md section 6 puts cached input below fresh input and output \
                 above it"
            ),
            BudgetError::PoolNotPositive { field } => write!(
                f,
                "the pool's `{field}` is zero, which admits nothing; a pool must be able \
                 to hold at least one credit"
            ),
            BudgetError::PoolOverflow {
                credits,
                tokens_per_credit,
            } => write!(
                f,
                "a pool of {credits} credits of {tokens_per_credit} weighted tokens each \
                 does not fit in a u64"
            ),
        }
    }
}

impl std::error::Error for BudgetError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_has_a_distinct_code() {
        // A code that two variants share cannot be pattern-matched by a caller
        // reading a log line, which is the whole reason the code exists.
        let codes = [
            BudgetError::Insufficient {
                requested: 1,
                available: 0,
            }
            .code(),
            BudgetError::ZeroReservation.code(),
            BudgetError::UnknownReservation {
                reservation: ReservationId::new(0),
            }
            .code(),
            BudgetError::GrantExceedsParent {
                parent: ReservationId::new(0),
                requested: 1,
                outstanding: 0,
            }
            .code(),
            BudgetError::AttributionIncomplete { field: "agent" }.code(),
            BudgetError::WeightNotPositive { class: "output" }.code(),
            BudgetError::WeightOutOfOrder {
                class: "output",
                weight: 1,
                fresh_input: 4,
            }
            .code(),
            BudgetError::PoolNotPositive { field: "credits" }.code(),
            BudgetError::PoolOverflow {
                credits: u64::MAX,
                tokens_per_credit: 2,
            }
            .code(),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for code in codes {
            assert!(seen.insert(code), "duplicate code: {code}");
        }
    }

    #[test]
    fn a_refusal_says_what_to_do_about_it() {
        let refusal = BudgetError::Insufficient {
            requested: 40_000,
            available: 12_000,
        };
        let text = refusal.to_string();
        assert!(text.contains("40000"), "{text}");
        assert!(text.contains("12000"), "{text}");
        assert!(text.contains("nothing was reserved"), "{text}");
    }
}
