//! Token counts, and the meter that produces them.
//!
//! # Why a count and not a tokenizer
//!
//! The compiler decides what fits before a request exists, so it needs a number
//! before any provider has seen the bytes. `replen-budget` settles at what the
//! provider reported, and that settlement is the truth; the number here is a
//! *pre-flight bound*, and it is a property of this crate rather than of a
//! model, which is what makes the compiler deterministic and testable.
//!
//! [`ByteMeter`] is the bound the crate ships with: four bytes per token,
//! rounded up, counted per line. It is deliberately simple for three reasons.
//!
//! - **It is deterministic.** A tokenizer is a data file with a version, and a
//!   version bump would change every compiled request without a code change.
//!   That is a real requirement for a later item and a distraction for this
//!   one, so the seam is a trait rather than a hard-coded function.
//! - **It is additive per line.** [`Meter::text`] is defined as the sum of
//!   [`Meter::line`] over the text's lines, so fitting a section line by line
//!   produces exactly the count of the text that is emitted. Without that
//!   property the report would disagree with the bytes by a few tokens per
//!   section and nobody could tell a rounding difference from a bug.
//! - **It errs high.** English prose runs near four bytes per token; dense
//!   code and identifiers run higher, so a budget met under this meter is met
//!   under a real tokenizer for the kind of text a request carries.
//!
//! # The one number that is not metered
//!
//! An image has no text to count and no cheap proxy for its cost. It is charged
//! [`IMAGE_TOKENS`] flat, so an image cannot pass through a budget unnoticed,
//! and [`crate::replen_context::Compiled::text`] renders it as a placeholder. That is the one
//! place where the report's arithmetic is not the byte count, and the constant
//! is named so a reviewer can see the guess rather than find it.

use std::fmt;
use std::ops::Add;

/// What one image is charged, in tokens.
///
/// A flat stand-in rather than a measurement: the request carries a URL or a
/// `data:` URI and nothing in this crate knows how large the image is. The
/// number is high enough that an image is never free and low enough that a
/// screenshot does not consume a whole turn's budget on its own. A meter that
/// knows better can be plugged in; the compiler's arithmetic then follows it
/// for text and still uses this constant for an image, which is why the value
/// lives here rather than in the default meter.
pub const IMAGE_TOKENS: Tokens = Tokens::new(1_000);

/// A count of tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tokens(u64);

impl Tokens {
    /// No tokens at all.
    pub const ZERO: Self = Self(0);

    /// A count.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Whether this is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// The smaller of two counts.
    ///
    /// A method rather than `std::cmp::min` because both arguments are counts
    /// and the reader should not have to check the order.
    #[must_use]
    pub const fn min(self, other: Self) -> Self {
        if self.0 <= other.0 { self } else { other }
    }

    /// The larger of two counts.
    #[must_use]
    pub const fn max(self, other: Self) -> Self {
        if self.0 >= other.0 { self } else { other }
    }

    /// `self` less `other`, and zero when `other` is the larger.
    ///
    /// Saturating rather than wrapping: a section whose allowance is smaller
    /// than what it already spent has nothing left, and a wrap would hand it
    /// nearly the whole budget back.
    #[must_use]
    pub const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl Add for Tokens {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl std::iter::Sum for Tokens {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, Add::add)
    }
}

impl fmt::Display for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What counts a piece of text.
///
/// The two methods are not independent: [`Meter::text`] has a default
/// implementation that sums [`Meter::line`] over the text's lines, and the
/// compiler relies on that. An implementation that overrides `text` with
/// something that is not that sum still compiles, and then the report's
/// arithmetic no longer equals the emitted bytes - so a meter overrides `line`
/// and leaves `text` alone. The compiler never calls `text` on a section it
/// fitted line by line; it sums what it placed.
pub trait Meter {
    /// What one line costs, counting the newline that ends it.
    ///
    /// One line rather than one string because a request is placed line by
    /// line: a section is cut at a line boundary, so the cost of a candidate
    /// addition is the cost of one line.
    fn line(&self, line: &str) -> Tokens;

    /// What a whole text costs: the sum over its lines.
    fn text(&self, text: &str) -> Tokens {
        text.lines().map(|line| self.line(line)).sum()
    }
}

/// The meter this crate ships with: four bytes per token, rounded up, per line.
///
/// `len + 1` because the newline that ends the line is a token in every
/// tokenizer worth the name, and an empty line is therefore one token rather
/// than none. Bytes rather than characters, so a line of non-ASCII costs what
/// its encoded size costs.
#[derive(Clone, Copy, Debug, Default)]
pub struct ByteMeter;

impl Meter for ByteMeter {
    fn line(&self, line: &str) -> Tokens {
        let bytes = line.len() as u64 + 1;
        Tokens::new(bytes.div_ceil(4))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_line_costs_one_token() {
        assert_eq!(ByteMeter.line(""), Tokens::new(1));
    }

    #[test]
    fn four_bytes_are_one_token() {
        // Three bytes plus the newline is exactly four.
        assert_eq!(ByteMeter.line("abc"), Tokens::new(1));
        // Four bytes plus the newline is five, which rounds up to two.
        assert_eq!(ByteMeter.line("abcd"), Tokens::new(2));
    }

    #[test]
    fn text_is_the_sum_of_its_lines() {
        let text = "one\ntwo\nthree";
        let summed: Tokens = text.lines().map(|line| ByteMeter.line(line)).sum();
        assert_eq!(ByteMeter.text(text), summed);
    }

    #[test]
    fn counts_saturate_rather_than_wrap() {
        assert_eq!(Tokens::new(3).saturating_sub(Tokens::new(9)), Tokens::ZERO);
        assert_eq!(
            Tokens::new(9).saturating_sub(Tokens::new(3)),
            Tokens::new(6)
        );
    }
}
