//! Provider and model rate limits: a token bucket per model key.
//!
//! The budget pool answers "may this run afford the work"; a token bucket
//! answers "may this provider accept the request now". They are different
//! questions with different refusals. A pool shortage is a deferral until a
//! run settles; a rate limit is a deferral until a clock tick, and the exact
//! tick is handed back so the caller does not guess.
//!
//! # Determinism
//!
//! The bucket is a function of `(capacity, refill_amount, refill_every, now)`.
//! `now` is supplied by the caller, as everywhere in this crate; the bucket
//! never reads a clock and never sleeps. A test can therefore move time in one
//! call and assert the exact retry tick.
//!
//! # One bucket per (provider, model)
//!
//! [`RateTable`] is keyed by [`ModelKey`], and a model without a bucket is
//! unlimited. That is deliberate: routing (P1.3) and configuration own the
//! rates, and a scheduler that invented a default would rate-limit a local
//! model as if it were a hosted one.

use std::collections::BTreeMap;

use crate::replen_scheduler::error::SetupError;
use crate::replen_scheduler::job::ModelKey;

/// A refilling allowance of requests.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TokenBucket {
    capacity: u64,
    refill_amount: u64,
    refill_every: u64,
    tokens: u64,
    last_refill: u64,
}

impl TokenBucket {
    /// A bucket that starts full.
    ///
    /// # Errors
    ///
    /// [`SetupError::BucketZero`] when the capacity, the refill amount or the
    /// refill interval is zero. Each one makes a bucket that can never admit
    /// anything or can never refill.
    pub const fn new(
        capacity: u64,
        refill_amount: u64,
        refill_every: u64,
    ) -> Result<Self, SetupError> {
        if capacity == 0 {
            return Err(SetupError::BucketZero { field: "capacity" });
        }
        if refill_amount == 0 {
            return Err(SetupError::BucketZero {
                field: "refill_amount",
            });
        }
        if refill_every == 0 {
            return Err(SetupError::BucketZero {
                field: "refill_every",
            });
        }
        Ok(Self {
            capacity,
            refill_amount,
            refill_every,
            tokens: capacity,
            last_refill: 0,
        })
    }

    /// The bucket's ceiling in requests.
    #[must_use]
    pub const fn capacity(&self) -> u64 {
        self.capacity
    }

    /// The requests currently held.
    #[must_use]
    pub const fn tokens(&self) -> u64 {
        self.tokens
    }

    /// Take `amount` requests at `now`, or report when the next one is due.
    ///
    /// # Errors
    ///
    /// The number of ticks until enough tokens exist. The caller defers the
    /// dispatch until then; it must not sleep.
    pub fn try_take(&mut self, now: u64, amount: u64) -> Result<(), u64> {
        self.refill(now);
        if amount == 0 {
            return Ok(());
        }
        if self.tokens >= amount {
            self.tokens -= amount;
            return Ok(());
        }
        let missing = amount - self.tokens;
        let intervals = missing.div_ceil(self.refill_amount);
        let elapsed = now.saturating_sub(self.last_refill);
        Err(intervals
            .saturating_mul(self.refill_every)
            .saturating_sub(elapsed))
    }

    fn refill(&mut self, now: u64) {
        let elapsed = now.saturating_sub(self.last_refill);
        let intervals = elapsed / self.refill_every;
        if intervals == 0 {
            return;
        }
        let added = intervals.saturating_mul(self.refill_amount);
        self.tokens = self.tokens.saturating_add(added).min(self.capacity);
        self.last_refill = self
            .last_refill
            .saturating_add(intervals.saturating_mul(self.refill_every));
    }
}

/// The buckets the scheduler consults, one per model key.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RateTable {
    buckets: BTreeMap<ModelKey, TokenBucket>,
}

impl RateTable {
    /// An empty table: every model is unlimited.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Give one model a bucket, replacing any bucket it already had.
    pub fn insert(&mut self, model: ModelKey, bucket: TokenBucket) {
        self.buckets.insert(model, bucket);
    }

    /// The bucket for one model, when it has one.
    #[must_use]
    pub fn bucket(&self, model: &ModelKey) -> Option<&TokenBucket> {
        self.buckets.get(model)
    }

    /// Take from one model's bucket.
    ///
    /// `None` means the model has no configured bucket and is unlimited.
    /// `Some(Ok(()))` means the request is admitted. `Some(Err(ticks))` means
    /// it is rate-limited and the next request is due in `ticks`.
    pub fn try_take(&mut self, model: &ModelKey, now: u64, amount: u64) -> Option<Result<(), u64>> {
        self.buckets
            .get_mut(model)
            .map(|bucket| bucket.try_take(now, amount))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> ModelKey {
        match ModelKey::new("synthetic", "deepseek-v4.1-flash") {
            Ok(model) => model,
            Err(error) => panic!("the fixture model should parse: {error}"),
        }
    }

    #[test]
    fn a_bucket_admits_up_to_its_capacity_then_reports_the_retry_tick() {
        let mut bucket = match TokenBucket::new(2, 1, 10) {
            Ok(bucket) => bucket,
            Err(error) => panic!("the fixture bucket should parse: {error}"),
        };
        assert_eq!(bucket.try_take(0, 1), Ok(()));
        assert_eq!(bucket.try_take(0, 1), Ok(()));
        assert_eq!(bucket.try_take(0, 1), Err(10));
        assert_eq!(bucket.try_take(5, 1), Err(5));
        assert_eq!(bucket.try_take(10, 1), Ok(()));
        assert_eq!(bucket.tokens(), 0);
    }

    #[test]
    fn a_refill_in_batches_counts_intervals_not_tokens() {
        let mut bucket = match TokenBucket::new(4, 2, 10) {
            Ok(bucket) => bucket,
            Err(error) => panic!("the fixture bucket should parse: {error}"),
        };
        assert_eq!(bucket.try_take(0, 4), Ok(()));
        assert_eq!(bucket.try_take(5, 4), Err(15));
        assert_eq!(bucket.try_take(20, 4), Ok(()));
    }

    #[test]
    fn a_zero_dimension_is_refused() {
        assert_eq!(
            TokenBucket::new(0, 1, 1).err(),
            Some(SetupError::BucketZero { field: "capacity" })
        );
        assert_eq!(
            TokenBucket::new(1, 0, 1).err(),
            Some(SetupError::BucketZero {
                field: "refill_amount"
            })
        );
        assert_eq!(
            TokenBucket::new(1, 1, 0).err(),
            Some(SetupError::BucketZero {
                field: "refill_every"
            })
        );
    }

    #[test]
    fn a_model_without_a_bucket_is_unlimited() {
        let mut table = RateTable::new();
        assert_eq!(table.try_take(&model(), 0, 1), None);
        assert!(table.bucket(&model()).is_none());
    }
}
