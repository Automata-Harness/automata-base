//! The typed failures of a compile.
//!
//! # A cut is not a failure, and a refusal is
//!
//! Most of what can go wrong here is not an error. A section that does not fit
//! is cut by its policy and reported in [`crate::replen_context::CompileReport`], because a
//! budget is a decision and a section that lost is an ordinary outcome. What is
//! an error is a request that cannot be *well formed*: a required section that
//! cannot be included at all, or a [`crate::replen_context::Limits`] that contradicts itself.
//! Both are configuration mistakes, and both are answered before any bytes are
//! produced rather than by sending a request with a hole in it.
//!
//! # Why the numbers are in the error
//!
//! `DoesNotFit` carries `need`, `allowance`, `share` and `total`. A message
//! that said "the tool results did not fit" would leave the operator guessing
//! which of the three bounds refused: the section's own share, the pool left
//! after the earlier required sections, or the pool as a whole. The four
//! numbers name the bound, and [`ContextError::bound`] says it in a word.

use std::error::Error;
use std::fmt;

use crate::replen_context::limits::SectionKind;
use crate::replen_context::tokens::Tokens;

/// Which bound refused a required section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    /// The section's own share is smaller than the section.
    Share,
    /// The pool has less left than the section needs.
    Pool,
}

impl Bound {
    /// The word a report uses for it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Share => "its share",
            Self::Pool => "the pool",
        }
    }
}

/// Why a request could not be compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextError {
    /// The request budget is zero, so nothing could be sent.
    ZeroBudget,
    /// A required section has no share, so it can never be included.
    ZeroShare {
        /// The section.
        kind: SectionKind,
    },
    /// A required section does not fit, and a required section is not cut.
    ///
    /// This is a refusal rather than a truncation because the two required
    /// sections cannot be cut without producing a request that is wrong rather
    /// than merely smaller: a system prompt cut in half is not the instructions,
    /// and a tool result cut in half is not the tool's answer. The caller's
    /// repair is compaction, not a smaller budget.
    DoesNotFit {
        /// The section.
        kind: SectionKind,
        /// What it costs when it is whole.
        need: Tokens,
        /// What the pool left for it.
        allowance: Tokens,
        /// The section's own share.
        share: Tokens,
        /// The request's total budget.
        total: Tokens,
    },
}

impl ContextError {
    /// Which bound refused, for [`ContextError::DoesNotFit`].
    ///
    /// `None` for every other variant, because no other variant is a bound.
    #[must_use]
    pub fn bound(&self) -> Option<Bound> {
        match self {
            Self::DoesNotFit { need, share, .. } if need > share => Some(Bound::Share),
            Self::DoesNotFit { .. } => Some(Bound::Pool),
            Self::ZeroBudget | Self::ZeroShare { .. } => None,
        }
    }

    /// A stable code, for a log line and for a test that must not match prose.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ZeroBudget => "context.zero_budget",
            Self::ZeroShare { .. } => "context.zero_share",
            Self::DoesNotFit { .. } => "context.does_not_fit",
        }
    }
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroBudget => write!(f, "the request budget is zero"),
            Self::ZeroShare { kind } => write!(
                f,
                "the {} section is required but its share is zero",
                kind.label()
            ),
            Self::DoesNotFit {
                kind,
                need,
                allowance,
                share,
                total,
            } => write!(
                f,
                "the {} section is required and needs {need} tokens, but {} left \
                 {allowance} of a {total}-token request (share {share})",
                kind.label(),
                if *need > *share {
                    Bound::Share.label()
                } else {
                    Bound::Pool.label()
                }
            ),
        }
    }
}

impl Error for ContextError {}
