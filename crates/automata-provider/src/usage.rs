//! One token shape for every provider.
//!
//! `SPEC.md` section 7.1 asks for usage normalised to input, cached input,
//! output and reasoning, and `docs/providers.md` asks for cache accounting in
//! one shape: `cache_read_tokens`, `cache_write_tokens`, both possibly zero.
//! This module is that shape, and the three rules that get a provider's numbers
//! into it.
//!
//! # The shape
//!
//! [`Usage::input`] is the whole prompt. Cache reads and cache writes are
//! *subsets* of it, which is the `OI` convention and the one the adapter
//! commits to: a provider that reports its cached tokens outside the prompt
//! count converts at its own edge, not here. [`Usage::billed_input`] is what is
//! left to charge at the full rate, and [`Usage::output`] already contains
//! [`Usage::reasoning`].
//!
//! # The three rules
//!
//! 1. **Reasoning is inside output, unless the provider said otherwise.** A
//!    provider that reports ten reasoning tokens and thirty output tokens has
//!    counted them inside, so the output figure stays thirty; adding the
//!    subset would bill the same ten tokens twice. A provider that reports ten
//!    reasoning tokens and thirty output tokens has counted them outside, so
//!    the output figure becomes forty. The test is arithmetic, not a provider
//!    name: reasoning greater than output cannot be a subset.
//! 2. **A figure reported twice is one figure.** Providers repeat cache counts
//!    in a trailer chunk, and some repeat them under two field names in the
//!    same object. [`Usage::merge`] takes the larger of two reports of the same
//!    counter, which is right for a cumulative report and right for a repeat.
//!    Summing is the defect: it bills the cache read twice.
//! 3. **Unreported is zero, not unknown.** A count the harness cannot see is a
//!    count it must not invent, and a provider that says nothing about caching
//!    must not be assumed to have had no cache.

use serde::{Deserialize, Serialize};

/// Token counts in the one shape the harness uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// The whole prompt, cache reads and writes included.
    pub input: u64,
    /// Prompt tokens served from a cache. A subset of [`Usage::input`].
    pub cache_read: u64,
    /// Prompt tokens written to a cache. A subset of [`Usage::input`].
    pub cache_write: u64,
    /// Output tokens produced, reasoning included.
    pub output: u64,
    /// Reasoning tokens. A subset of [`Usage::output`].
    pub reasoning: u64,
    /// What the endpoint said it charged for the call, in millionths of USD,
    /// when the protocol reports an actual charge (for example `OpenRouter`'s
    /// `usage.cost`). This beats any rate card at settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_cost_micros: Option<u64>,
}

/// The counts exactly as one provider report gave them.
///
/// The wire decoder fills this in from whatever field names the provider used
/// and hands it to [`Usage::from_reported`], which is where the rules live. The
/// split matters: a decoder is a pile of field names that will be wrong again,
/// and the arithmetic should not have to be re-derived for each one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reported {
    /// The prompt, as reported.
    pub input: u64,
    /// The output, as reported.
    pub output: u64,
    /// Reasoning tokens, when the provider separated them.
    pub reasoning: u64,
    /// Cache reads, when the provider reported any.
    pub cache_read: u64,
    /// Cache writes, when the provider reported any.
    pub cache_write: u64,
}

impl Usage {
    /// Nothing counted yet.
    pub const ZERO: Self = Self {
        input: 0,
        cache_read: 0,
        cache_write: 0,
        output: 0,
        reasoning: 0,
        reported_cost_micros: None,
    };

    /// Normalise one provider report.
    ///
    /// Applies rule 1: reasoning is a subset of output, unless the provider's
    /// own arithmetic says it is not.
    #[must_use]
    pub const fn from_reported(reported: Reported) -> Self {
        let output = if reported.reasoning > reported.output {
            reported.output.saturating_add(reported.reasoning)
        } else {
            reported.output
        };
        Self {
            input: reported.input,
            cache_read: reported.cache_read,
            cache_write: reported.cache_write,
            output,
            reasoning: reported.reasoning,
            reported_cost_micros: None,
        }
    }

    /// Attach an endpoint-reported charge to this usage.
    #[must_use]
    pub const fn with_reported_cost_micros(mut self, micros: Option<u64>) -> Self {
        self.reported_cost_micros = micros;
        self
    }

    /// Attach an endpoint-reported charge given in USD (for example `OpenRouter`
    /// `usage.cost`), rounding to millionths of a dollar.
    #[must_use]
    pub fn with_reported_cost_usd(mut self, cost: Option<f64>) -> Self {
        if let Some(cost) = cost.filter(|cost| cost.is_finite() && *cost >= 0.0) {
            let micros = (cost * 1_000_000.0).round();
            self.reported_cost_micros = Some(
                serde_json::Number::from_f64(micros)
                    .and_then(|number| number.as_u64())
                    .unwrap_or(u64::MAX),
            );
        }
        self
    }

    /// Fold a later report of the same turn into this one.
    ///
    /// Rule 2: per counter, the larger of the two. A cumulative report grows,
    /// so the later value wins; a repeated report does not, so the repeat
    /// changes nothing. Neither is summed.
    pub fn merge(&mut self, later: &Self) {
        self.input = self.input.max(later.input);
        self.cache_read = self.cache_read.max(later.cache_read);
        self.cache_write = self.cache_write.max(later.cache_write);
        self.output = self.output.max(later.output);
        self.reasoning = self.reasoning.max(later.reasoning);
        self.reported_cost_micros = self.reported_cost_micros.max(later.reported_cost_micros);
    }

    /// The prompt tokens charged at the full input rate.
    ///
    /// Saturating, because a provider that reports a cache read larger than its
    /// own prompt count is wrong, and being wrong is not a reason to wrap.
    #[must_use]
    pub const fn billed_input(&self) -> u64 {
        self.input
            .saturating_sub(self.cache_read)
            .saturating_sub(self.cache_write)
    }

    /// Whether the provider reported anything at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.input == 0 && self.output == 0
    }
}

#[cfg(test)]
mod tests {
    use super::{Reported, Usage};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn reasoning_inside_output_is_not_added_twice() -> Fallible {
        // Thirty output tokens, ten of which are reasoning: the wire said
        // thirty, so the bill says thirty.
        let usage = Usage::from_reported(Reported {
            input: 100,
            output: 30,
            reasoning: 10,
            ..Reported::default()
        });
        assert_eq!(usage.output, 30);
        assert_eq!(usage.reasoning, 10);
        Ok(())
    }

    #[test]
    fn reasoning_outside_output_is_added_once() -> Fallible {
        // Forty reasoning tokens and thirty output tokens: forty cannot be a
        // subset of thirty, so the provider counted them apart.
        let usage = Usage::from_reported(Reported {
            input: 100,
            output: 30,
            reasoning: 40,
            ..Reported::default()
        });
        assert_eq!(usage.output, 70);
        assert_eq!(usage.reasoning, 40);
        Ok(())
    }

    #[test]
    fn a_repeated_cache_report_is_one_report() -> Fallible {
        let first = Usage::from_reported(Reported {
            input: 100,
            output: 20,
            cache_read: 64,
            ..Reported::default()
        });
        let mut merged = first;
        merged.merge(&first);
        assert_eq!(merged.cache_read, 64, "a repeat must not be summed");
        assert_eq!(merged.input, 100);
        assert_eq!(merged.output, 20);
        Ok(())
    }

    #[test]
    fn a_cumulative_report_grows_to_the_later_value() -> Fallible {
        let mut running = Usage::from_reported(Reported {
            input: 100,
            output: 20,
            ..Reported::default()
        });
        running.merge(&Usage::from_reported(Reported {
            input: 100,
            output: 55,
            cache_read: 64,
            ..Reported::default()
        }));
        assert_eq!(running.output, 55);
        assert_eq!(running.cache_read, 64);
        assert_eq!(running.input, 100);
        Ok(())
    }

    #[test]
    fn billed_input_excludes_the_cached_part() -> Fallible {
        let usage = Usage {
            input: 100,
            cache_read: 64,
            cache_write: 8,
            output: 20,
            reasoning: 0,
            reported_cost_micros: None,
        };
        assert_eq!(usage.billed_input(), 28);
        assert_eq!(Usage::ZERO.billed_input(), 0);
        // A provider that reports more cached tokens than prompt tokens is
        // wrong, and saturates rather than wrapping.
        let broken = Usage {
            input: 10,
            cache_read: 64,
            ..Usage::ZERO
        };
        assert_eq!(broken.billed_input(), 0);
        Ok(())
    }

    #[test]
    fn an_empty_usage_says_so() -> Fallible {
        assert!(Usage::ZERO.is_empty());
        assert!(
            !Usage {
                input: 1,
                ..Usage::ZERO
            }
            .is_empty()
        );
        Ok(())
    }
}
