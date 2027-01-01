//! A seeded generator, so a failing case reproduces from its seed.
//!
//! `RandomState` and `HashMap` iteration order are deliberately not used
//! anywhere in a fixture: both are seeded from the host, so a test that depended
//! on them would pass on one machine and fail on the next. [`SeededRng`] is
//! `SplitMix64`, which is specified arithmetic: the same seed yields the same
//! sequence on every platform, every toolchain and every run, and the sequence
//! is pinned by a golden vector in the tests below.
//!
//! It is not a cryptographic generator and nothing here treats it as one.

use crate::replen_testkit::hash::fnv1a_64;

/// The multiplier `SplitMix64` mixes with.
const GOLDEN_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

/// A deterministic generator.
#[derive(Clone, Debug)]
pub struct SeededRng {
    state: u64,
    draws: u64,
}

impl SeededRng {
    /// A generator seeded with `seed`.
    ///
    /// Two generators with the same seed produce the same sequence, always.
    /// That is the whole contract, and every seeded fixture in this tree leans
    /// on it.
    #[must_use]
    pub const fn seeded(seed: u64) -> Self {
        Self {
            state: seed,
            draws: 0,
        }
    }

    /// The next 64 bits.
    pub const fn next_u64(&mut self) -> u64 {
        self.draws = self.draws.saturating_add(1);
        self.state = self.state.wrapping_add(GOLDEN_GAMMA);
        let mut mixed = self.state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// A value in `0..bound`.
    ///
    /// Rejection sampling, so the result is not biased by a modulo. `0` and `1`
    /// return `0`: an empty range has one answer and no draw is spent on it.
    pub const fn below(&mut self, bound: u64) -> u64 {
        if bound <= 1 {
            return 0;
        }
        // The largest multiple of `bound` that fits, so every accepted value has
        // the same number of preimages.
        let limit = u64::MAX - (u64::MAX % bound);
        loop {
            let value = self.next_u64();
            if value < limit {
                return value % bound;
            }
        }
    }

    /// True with probability `percent` in a hundred.
    ///
    /// `0` is never and `100` is always, which is what a test that wants to
    /// disable a branch means.
    pub fn chance(&mut self, percent: u8) -> bool {
        if percent == 0 {
            return false;
        }
        if percent >= 100 {
            return true;
        }
        self.below(100) < u64::from(percent)
    }

    /// A uniformly random permutation of `items`.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        // Fisher-Yates, backwards.
        for index in (1..items.len()).rev() {
            let exclusive = u64::try_from(index).unwrap_or(0) + 1;
            let swap = usize::try_from(self.below(exclusive)).unwrap_or(0);
            items.swap(index, swap);
        }
    }

    /// How many values have been drawn.
    #[must_use]
    pub const fn draws(&self) -> u64 {
        self.draws
    }

    /// A generator for a named sub-stream.
    ///
    /// Derived from the parent's next value and the label, so two sub-streams of
    /// one test are independent and both are reproducible from the one seed the
    /// failure message prints.
    #[must_use]
    pub fn fork(&mut self, label: &str) -> Self {
        let mixed = self.next_u64() ^ fnv1a_64(label.as_bytes());
        Self::seeded(mixed)
    }
}

#[cfg(test)]
mod tests {
    use super::SeededRng;

    /// The sequence is the contract. If this vector changes, every property
    /// test in the tree changes its cases, so the change is deliberate or it is
    /// a defect.
    #[test]
    fn the_sequence_is_pinned() {
        let mut rng = SeededRng::seeded(0);
        let drawn: Vec<u64> = (0..8).map(|_| rng.next_u64()).collect();
        assert_eq!(
            drawn,
            vec![
                0xe220_a839_7b1d_cdaf,
                0x6e78_9e6a_a1b9_65f4,
                0x06c4_5d18_8009_454f,
                0xf88b_b8a8_724c_81ec,
                0x1b39_896a_51a8_749b,
                0x53cb_9f0c_747e_a2ea,
                0x2c82_9abe_1f45_32e1,
                0xc584_133a_c916_ab3c,
            ]
        );
    }

    #[test]
    fn the_same_seed_replays_and_a_different_one_does_not() {
        let mut first = SeededRng::seeded(7);
        let mut second = SeededRng::seeded(7);
        let mut other = SeededRng::seeded(8);
        let a: Vec<u64> = (0..32).map(|_| first.next_u64()).collect();
        let b: Vec<u64> = (0..32).map(|_| second.next_u64()).collect();
        let c: Vec<u64> = (0..32).map(|_| other.next_u64()).collect();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn below_stays_in_range_over_many_draws() {
        let mut rng = SeededRng::seeded(11);
        for bound in [1_u64, 2, 3, 7, 100, 1_000] {
            for _ in 0..1_000 {
                assert!(rng.below(bound) < bound, "bound {bound} escaped");
            }
        }
        assert_eq!(rng.below(0), 0);
        assert_eq!(rng.below(1), 0);
    }

    /// Not a distribution test: a coarse guard against `below` returning a
    /// constant, which would make every generated case the same case.
    #[test]
    fn below_reaches_both_ends() {
        let mut rng = SeededRng::seeded(13);
        let mut seen = [false; 10];
        for _ in 0..10_000 {
            let value = usize::try_from(rng.below(10)).unwrap_or(0);
            if let Some(slot) = seen.get_mut(value) {
                *slot = true;
            }
        }
        assert!(seen.iter().all(|hit| *hit), "some value was never drawn");
    }

    #[test]
    fn chance_is_exact_at_the_ends() {
        let mut rng = SeededRng::seeded(17);
        for _ in 0..100 {
            assert!(!rng.chance(0));
            assert!(rng.chance(100));
        }
    }

    #[test]
    fn draws_counts_the_values_consumed() {
        let mut rng = SeededRng::seeded(29);
        assert_eq!(rng.draws(), 0);
        let _ = rng.next_u64();
        assert_eq!(rng.draws(), 1);
        let _ = rng.below(0);
        let _ = rng.below(1);
        assert_eq!(rng.draws(), 1, "an empty range spends no draw");
        let value = rng.below(2);
        assert!(value < 2);
        assert_eq!(rng.draws(), 2);
        let _ = rng.fork("child");
        assert_eq!(rng.draws(), 3, "a fork draws the parent's next value");
        let mut items = [1_u32, 2, 3, 4];
        rng.shuffle(&mut items);
        assert_eq!(rng.draws(), 6, "a four-item shuffle draws three swaps");
    }

    #[test]
    fn shuffle_permutes_and_replays() {
        let mut items: Vec<u32> = (0..16).collect();
        let mut rng = SeededRng::seeded(19);
        rng.shuffle(&mut items);
        assert_ne!(items, (0..16).collect::<Vec<u32>>());

        let mut sorted = items.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..16).collect::<Vec<u32>>());

        let mut again: Vec<u32> = (0..16).collect();
        SeededRng::seeded(19).shuffle(&mut again);
        assert_eq!(items, again);
    }

    #[test]
    fn forked_streams_are_independent_and_reproducible() {
        let mut rng = SeededRng::seeded(23);
        let mut left = rng.fork("left");
        let mut right = rng.fork("right");
        let left_values: Vec<u64> = (0..8).map(|_| left.next_u64()).collect();
        let right_values: Vec<u64> = (0..8).map(|_| right.next_u64()).collect();
        assert_ne!(left_values, right_values);

        let mut again = SeededRng::seeded(23);
        let mut left_again = again.fork("left");
        let replayed: Vec<u64> = (0..8).map(|_| left_again.next_u64()).collect();
        assert_eq!(left_values, replayed);
    }
}
