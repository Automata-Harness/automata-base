//! What a turn costs in money: a price record and the arithmetic it drives.
//!
//! The ledger's unit is the weighted token, and that is what it charges the
//! pool. Money is a second reading of the same usage, and it is computed here
//! and nowhere else so that two surfaces cannot disagree about a bill.
//!
//! # The record
//!
//! [`Price`] is four rates per million tokens, in millionths of the currency's
//! unit. The classes are the ones [`Usage`] carries: the fresh part of the
//! prompt, a cache read, a cache write, and output. Reasoning is a subset of
//! output and is not billed twice, for the same reason [`Weights`] gives it no
//! weight of its own.
//!
//! # USD only, and stated
//!
//! There is no currency conversion and no currency in [`Price`]: the unit is
//! US dollars, [`Money::CURRENCY`] says so, and the wire record repeats it. A
//! price record that named a second currency would invite the conversion this
//! crate refuses to do.
//!
//! # A missing price is unknown, never zero
//!
//! [`Price`] is looked up by model name. A model with no entry yields
//! [`None`] for its turn, and a total that includes an unpriced turn is
//! [`None`] as well: a partial sum presented as a total is a wrong number that
//! looks right. Zero tokens against a known price is `Some(0)`, which is the
//! bill that says the work was free.
//!
//! [`Weights`]: crate::replen_budget::Weights

use std::collections::BTreeMap;

use crate::replen_budget::weights::Usage;

/// The rates one model bills at, in millionths of USD per million tokens.
///
/// The fields are the four token classes [`Usage`] reports. A provider that
/// does not charge for a class writes `0`; a provider whose rate is unknown is
/// not given a price record at all, which is why the record is [`Option`] on
/// the model and not four zeros here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Price {
    /// Millionths of USD per million fresh prompt tokens.
    pub input: u64,
    /// Millionths of USD per million prompt tokens served from a cache.
    pub cache_read: u64,
    /// Millionths of USD per million prompt tokens written to a cache.
    pub cache_write: u64,
    /// Millionths of USD per million output tokens, reasoning included.
    pub output: u64,
    /// Up to four context-size tiers; the highest threshold at or below the
    /// prompt size replaces the base four rates for that call.
    pub tiers: [Option<Tier>; 4],
    /// Where this rate card came from (`config`, `provider_discovery`, `models_dev`).
    pub source: &'static str,
}

/// One context-size price tier: a minimum prompt size and its four rates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tier {
    /// Prompt tokens at or above which this tier applies.
    pub min_input: u64,
    /// Millionths of USD per million fresh prompt tokens.
    pub input: u64,
    /// Millionths of USD per million cache-read prompt tokens.
    pub cache_read: u64,
    /// Millionths of USD per million cache-write prompt tokens.
    pub cache_write: u64,
    /// Millionths of USD per million output tokens.
    pub output: u64,
}

impl Price {
    /// A price record with those four rates.
    #[must_use]
    pub const fn new(input: u64, cache_read: u64, cache_write: u64, output: u64) -> Self {
        Self {
            input,
            cache_read,
            cache_write,
            output,
            tiers: [None; 4],
            source: "config",
        }
    }

    /// Record the provenance of this resolved rate card.
    #[must_use]
    pub const fn with_source(mut self, source: &'static str) -> Self {
        self.source = source;
        self
    }

    /// Attach context-size tiers (threshold, rate card), keeping up to four.
    #[must_use]
    pub fn with_tiers(mut self, tiers: &[(u64, Self)]) -> Self {
        for (slot, (min_input, price)) in self.tiers.iter_mut().zip(tiers.iter()) {
            *slot = Some(Tier {
                min_input: *min_input,
                input: price.input,
                cache_read: price.cache_read,
                cache_write: price.cache_write,
                output: price.output,
            });
        }
        self
    }

    /// What one usage report costs at these rates.
    ///
    /// The uncached part of the prompt is billed at [`Price::input`]; cache
    /// reads and writes are carved out and billed at their own rates; output is
    /// billed whole, reasoning included. The sum is exact to the micro: the
    /// numerator is computed in `u128` and divided once, so a rate below one
    /// micro per token does not lose precision class by class.
    #[must_use]
    pub fn of(self, usage: Usage) -> Money {
        if let Some(micros) = usage.reported_cost_micros {
            return Money { micros };
        }
        let tier = self
            .tiers
            .iter()
            .flatten()
            .filter(|tier| usage.input >= tier.min_input)
            .max_by_key(|tier| tier.min_input);
        let (input, cache_read, cache_write, output) = tier.map_or(
            (self.input, self.cache_read, self.cache_write, self.output),
            |tier| (tier.input, tier.cache_read, tier.cache_write, tier.output),
        );
        let fresh = u128::from(usage.fresh_input()) * u128::from(input);
        let read = u128::from(usage.cache_read) * u128::from(cache_read);
        let write = u128::from(usage.cache_write) * u128::from(cache_write);
        let out = u128::from(usage.output) * u128::from(output);
        let numerator = fresh + read + write + out;
        Money {
            micros: u64::try_from(numerator / 1_000_000).unwrap_or(u64::MAX),
        }
    }
}

/// The price records the ledger looks a turn's model up in.
///
/// A model absent from the table is unpriced; the ledger reports [`None`] for
/// that turn rather than a guess. The table is installed by the daemon from the
/// resolved `[routing.models]` catalogue, which is the only place a price is
/// configured.
pub type PriceTable = BTreeMap<String, Price>;

/// An amount of money, in millionths of the currency's unit.
///
/// The currency is US dollars and [`Money::CURRENCY`] states it; there is no
/// field because there is no second currency. A micro is a millionth of a
/// dollar, which is the unit the wire record carries so that no float crosses
/// the protocol.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Money {
    /// Millionths of a US dollar.
    pub micros: u64,
}

impl Money {
    /// The currency every amount is in.
    pub const CURRENCY: &'static str = "USD";

    /// Nothing, which is a bill and not an absence.
    pub const ZERO: Self = Self { micros: 0 };

    /// The amount `micros` millionths of a dollar.
    #[must_use]
    pub const fn from_micros(micros: u64) -> Self {
        Self { micros }
    }

    /// The sum of two amounts, saturating rather than wrapping.
    #[must_use]
    pub const fn add(self, other: Self) -> Self {
        Self {
            micros: self.micros.saturating_add(other.micros),
        }
    }

    /// The amount in whole cents, for a reader that wants dollars.
    ///
    /// A floor, not a rounded figure: this crate has no floats and a cent it
    /// did not collect is not a cent it reports.
    #[must_use]
    pub const fn cents(self) -> u64 {
        self.micros / 10_000
    }
}

#[cfg(test)]
mod tests {
    use super::{Money, Price};
    use crate::replen_budget::weights::Usage;

    #[test]
    fn an_endpoint_reported_charge_beats_the_rate_card() {
        let price = Price::new(10_000_000, 0, 0, 20_000_000);
        let usage = Usage {
            input: 1_000,
            output: 1_000,
            reported_cost_micros: Some(7),
            ..Usage::default()
        };
        assert_eq!(price.of(usage), Money::from_micros(7));
    }

    #[test]
    fn a_context_tier_replaces_the_base_rates_above_its_threshold() {
        let base = Price::new(1_000_000, 0, 0, 2_000_000);
        let high = Price::new(4_000_000, 0, 0, 8_000_000);
        let price = base.with_tiers(&[(100_000, high)]);
        let small = Usage {
            input: 50_000,
            output: 0,
            ..Usage::default()
        };
        let large = Usage {
            input: 150_000,
            output: 0,
            ..Usage::default()
        };
        assert_eq!(price.of(small).micros, 50_000);
        assert_eq!(price.of(large).micros, 600_000);
    }
}
