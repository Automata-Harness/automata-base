//! What a token weighs: integer weights, and the weighted total they produce.
//!
//! `SPEC.md` section 6 states the accounting rule in one sentence: "Budget
//! accounting is in weighted tokens: cached input weighs less, output weighs
//! more, reasoning tokens are output." This module is that sentence as data and
//! as arithmetic, and it is the only place in the crate where a weight is
//! applied.
//!
//! Three decisions are deliberate.
//!
//! - **Integers only.** A weight is a `u64` and a weighted token is a `u64`.
//!   There is no float anywhere in this crate, so the totals are exact, the
//!   comparison against a reservation is exact, and two runs over the same
//!   usage produce the same number on every machine. A weight is a relative
//!   cost, not a price: the absolute scale is what makes `cache_read` smaller
//!   than `fresh_input`, and the default scale is 1 for a cached read, 2 for a
//!   cache write, 4 for a fresh input token and 12 for an output token.
//! - **The ordering is checked, not assumed.** [`Weights::validate`] refuses a
//!   set where cached input is not below fresh input, or where output is not
//!   above it. A configuration that inverts the specification's rule is a
//!   refusal at construction, not a quiet re-weighting at settlement.
//! - **Reasoning has no weight of its own.** It is a subset of
//!   [`Usage::output`], so it is already counted at the output weight; a second
//!   weight for it would double-charge every reasoning token. The field is kept
//!   on [`Usage`] because a report carries it and an audit reads it, not
//!   because the arithmetic uses it.

use crate::replen_budget::error::BudgetError;

/// The relative cost of each class of token.
///
/// The defaults are [`Weights::default`]: a cached read costs one unit, a cache
/// write two, a fresh input token four, and an output token twelve. Output is
/// above fresh input and cached input is below it, which is the ordering
/// `SPEC.md` section 6 requires; [`Weights::validate`] is what refuses anything
/// else.
///
/// The fields are public because this type is configuration: layer 1 of
/// `SPEC.md` section 5 is TOML under the workspace marker, and a weight set is one of
/// values a deployment may change. Validation is not skipped by that: it runs
/// in [`Weights::validate`], and [`crate::replen_budget::Ledger::new`] calls it, so an invalid
/// set cannot reach the arithmetic.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    /// The weight of a prompt token served from a cache.
    ///
    /// This is the one class the specification places *below* fresh input, and
    /// it is the reason caching is worth doing at all.
    pub cache_read: u64,
    /// The weight of a prompt token written to a cache.
    ///
    /// A cache write is cached input too, so it is held below fresh input. A
    /// provider that charges a premium for the write expresses that by raising
    /// [`Weights::fresh_input`] and this weight together, which keeps the
    /// ordering the specification asks for.
    pub cache_write: u64,
    /// The weight of a prompt token that was neither read from nor written to a
    /// cache.
    pub fresh_input: u64,
    /// The weight of an output token, reasoning tokens included.
    pub output: u64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            cache_read: 1,
            cache_write: 2,
            fresh_input: 4,
            output: 12,
        }
    }
}

impl Weights {
    /// Build a weight set. Validation is [`Weights::validate`], not this.
    #[must_use]
    pub const fn new(cache_read: u64, cache_write: u64, fresh_input: u64, output: u64) -> Self {
        Self {
            cache_read,
            cache_write,
            fresh_input,
            output,
        }
    }

    /// Refuse a weight set that contradicts the specification's ordering.
    ///
    /// Three rules, each of them a sentence of `SPEC.md` section 6 made
    /// checkable: every class costs something, cached input is below fresh
    /// input, and output is above it.
    ///
    /// # Errors
    ///
    /// [`BudgetError::WeightNotPositive`] for a zero class, and
    /// [`BudgetError::WeightOutOfOrder`] when cached input is not below fresh
    /// input or output is not above it.
    pub fn validate(&self) -> Result<(), BudgetError> {
        let classes = [
            ("cache_read", self.cache_read),
            ("cache_write", self.cache_write),
            ("fresh_input", self.fresh_input),
            ("output", self.output),
        ];
        for (class, weight) in classes {
            if weight == 0 {
                return Err(BudgetError::WeightNotPositive { class });
            }
        }
        for (class, weight) in [
            ("cache_read", self.cache_read),
            ("cache_write", self.cache_write),
        ] {
            if weight >= self.fresh_input {
                return Err(BudgetError::WeightOutOfOrder {
                    class,
                    weight,
                    fresh_input: self.fresh_input,
                });
            }
        }
        if self.output <= self.fresh_input {
            return Err(BudgetError::WeightOutOfOrder {
                class: "output",
                weight: self.output,
                fresh_input: self.fresh_input,
            });
        }
        Ok(())
    }

    /// The weighted total of one usage report.
    ///
    /// The uncached part of [`Usage::input`] is what [`Weights::fresh_input`]
    /// weighs; cache reads and cache writes are carved out of it and weighed at
    /// their own rates. [`Usage::output`] is weighed as a whole, reasoning
    /// included, because reasoning is a subset of it.
    ///
    /// Arithmetic saturates rather than wrapping, for the reason the budget
    /// projection gives: a saturated total is a wrong number a reader can see,
    /// where a wrapped one is a small number that looks right. The subtraction
    /// saturates too, so a provider that reports more cached tokens than input
    /// tokens yields a fresh count of zero rather than a huge one.
    #[must_use]
    pub const fn weighted(&self, usage: Usage) -> u64 {
        let cached = usage.cache_read.saturating_add(usage.cache_write);
        usage
            .input
            .saturating_sub(cached)
            .saturating_mul(self.fresh_input)
            .saturating_add(usage.cache_read.saturating_mul(self.cache_read))
            .saturating_add(usage.cache_write.saturating_mul(self.cache_write))
            .saturating_add(usage.output.saturating_mul(self.output))
    }
}

/// The five counters one provider report gives, normalised.
///
/// The same five counters as `replen-provider`'s `Usage`, and deliberately a copy
/// rather than a dependency: this crate is arithmetic over core identifiers and
/// nothing else, and `replen-provider` depends on `replen-core` beside it. The
/// adapter between the two is a field-for-field copy, which is cheaper to read
/// than a second set of rules about what a cache read means.
///
/// The two subset facts are the ones that matter to the arithmetic:
/// [`Usage::cache_read`] and [`Usage::cache_write`] are subsets of
/// [`Usage::input`], and [`Usage::reasoning`] is a subset of [`Usage::output`].
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Usage {
    /// The whole prompt, cache reads and writes included.
    pub input: u64,
    /// Prompt tokens served from a cache. A subset of [`Usage::input`].
    pub cache_read: u64,
    /// Prompt tokens written to a cache. A subset of [`Usage::input`].
    pub cache_write: u64,
    /// Output tokens produced, reasoning included.
    pub output: u64,
    /// Reasoning tokens. A subset of [`Usage::output`], kept for the audit.
    pub reasoning: u64,
    /// Actual charge reported by the endpoint in millionths of USD, when known.
    /// A reported charge takes precedence over a rate card in [`crate::replen_budget::Price`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_cost_micros: Option<u64>,
}

impl Usage {
    /// The part of the prompt that was neither read from nor written to a
    /// cache, saturating at zero when a provider reports an impossible split.
    #[must_use]
    pub const fn fresh_input(self) -> u64 {
        self.input
            .saturating_sub(self.cache_read.saturating_add(self.cache_write))
    }

    /// The weighted total of this report, at the given weights.
    #[must_use]
    pub const fn weighted(self, weights: Weights) -> u64 {
        weights.weighted(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_weights_keep_the_specified_ordering() -> Result<(), BudgetError> {
        let weights = Weights::default();
        weights.validate()?;
        assert!(weights.cache_read < weights.fresh_input);
        assert!(weights.cache_write < weights.fresh_input);
        assert!(weights.output > weights.fresh_input);
        Ok(())
    }

    #[test]
    fn a_cached_input_token_weighs_less_than_a_fresh_one() {
        let weights = Weights::default();
        let fresh = weights.weighted(Usage {
            input: 1_000,
            ..Usage::default()
        });
        let cached = weights.weighted(Usage {
            input: 1_000,
            cache_read: 1_000,
            ..Usage::default()
        });
        assert_eq!(fresh, 4_000);
        assert_eq!(cached, 1_000);
        assert!(cached < fresh);
    }

    #[test]
    fn an_output_token_weighs_more_than_a_fresh_input_token() {
        let weights = Weights::default();
        let input = weights.weighted(Usage {
            input: 1_000,
            ..Usage::default()
        });
        let output = weights.weighted(Usage {
            output: 1_000,
            ..Usage::default()
        });
        assert_eq!(output, 12_000);
        assert!(output > input);
    }

    #[test]
    fn reasoning_is_weighted_as_output_and_never_twice() {
        // The property the specification states in words: reasoning tokens are
        // output tokens. A usage that reports 1_000 output of which 800 is
        // reasoning costs exactly what 1_000 output costs.
        let weights = Weights::default();
        let plain = Usage {
            output: 1_000,
            ..Usage::default()
        };
        let with_reasoning = Usage {
            output: 1_000,
            reasoning: 800,
            ..Usage::default()
        };
        assert_eq!(weights.weighted(plain), weights.weighted(with_reasoning));
        assert_eq!(weights.weighted(with_reasoning), 12_000);
    }

    #[test]
    fn the_prompt_is_split_between_cached_and_fresh() {
        let weights = Weights::default();
        let usage = Usage {
            input: 10_000,
            cache_read: 6_000,
            cache_write: 1_000,
            output: 500,
            reasoning: 100,
            reported_cost_micros: None,
        };
        assert_eq!(usage.fresh_input(), 3_000);
        // 3_000 * 4 + 6_000 * 1 + 1_000 * 2 + 500 * 12
        assert_eq!(weights.weighted(usage), 12_000 + 6_000 + 2_000 + 6_000);
        assert_eq!(usage.weighted(weights), 26_000);
    }

    #[test]
    fn a_provider_that_reports_more_cached_than_input_yields_no_fresh_tokens() {
        let weights = Weights::default();
        let usage = Usage {
            input: 100,
            cache_read: 80,
            cache_write: 80,
            ..Usage::default()
        };
        assert_eq!(usage.fresh_input(), 0);
        // The cached classes are still charged at their own weights.
        assert_eq!(weights.weighted(usage), 80 + 160);
    }

    #[test]
    fn weighting_saturates_rather_than_wrapping() {
        let weights = Weights::default();
        let usage = Usage {
            input: u64::MAX,
            output: u64::MAX,
            ..Usage::default()
        };
        assert_eq!(weights.weighted(usage), u64::MAX);
    }

    #[test]
    fn a_zero_weight_is_refused() {
        let weights = Weights::new(1, 2, 4, 0);
        let refused = weights.validate();
        assert_eq!(
            refused,
            Err(BudgetError::WeightNotPositive { class: "output" })
        );
    }

    #[test]
    fn cached_input_at_or_above_fresh_input_is_refused() {
        let read = Weights::new(4, 2, 4, 12).validate();
        assert!(
            matches!(
                read,
                Err(BudgetError::WeightOutOfOrder {
                    class: "cache_read",
                    weight: 4,
                    fresh_input: 4
                })
            ),
            "unexpected: {read:?}"
        );
        let write = Weights::new(1, 9, 4, 12).validate();
        assert!(
            matches!(
                write,
                Err(BudgetError::WeightOutOfOrder {
                    class: "cache_write",
                    ..
                })
            ),
            "unexpected: {write:?}"
        );
    }

    #[test]
    fn output_at_or_below_fresh_input_is_refused() {
        let refused = Weights::new(1, 2, 4, 4).validate();
        assert!(
            matches!(
                refused,
                Err(BudgetError::WeightOutOfOrder {
                    class: "output",
                    weight: 4,
                    fresh_input: 4
                })
            ),
            "unexpected: {refused:?}"
        );
    }
}
