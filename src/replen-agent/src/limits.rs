//! The bounds on a run, and the typed reason it stopped.
//!
//! `P1.5`'s last work bullet: "Limits: turns, wall clock, tokens, tool calls.
//! Each is a typed stop reason." A boolean would be the easy version - `fn
//! over_limit(&self) -> bool` - and it is the version that produces a run which
//! stopped for a reason nobody can read. So every bound has a name, the reason
//! carries the numbers it was measured against, and [`StopReason`] is the type
//! the loop returns.
//!
//! # Four bounds, and where each is checked
//!
//! | bound | checked | unit |
//! |---|---|---|
//! | [`Limits::turns`] | before every model call | model calls |
//! | [`Limits::wall_clock`] | before every model call and every tool call, and after every wait | milliseconds on the injected clock |
//! | [`Limits::tokens`] | after every model call | weighted tokens, the budget's unit |
//! | [`Limits::tool_calls`] | before every dispatch | dispatched calls |
//!
//! The tokens bound is weighted rather than raw because `SPEC.md` section 6
//! makes weighted tokens the accounting unit, and a limit in a different unit
//! from the budget would let a run be inside its token limit and over its
//! budget at the same time.
//!
//! # Why the defaults are numbers and not "unlimited"
//!
//! A run with no turn bound is the unbounded loop the review checklist asks
//! about. [`Limits::default`] is therefore a real bound - twenty-four turns,
//! thirty minutes, two million weighted tokens, sixty-four tool calls - and a
//! caller that wants a different one says so. There is no `Limits::unlimited`,
//! because the one caller that would reach for it is the caller that is about to
//! write the bug.

use crate::replen_agent::clock::Millis;

/// What a run may spend before it must stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How many model calls the run may make.
    pub turns: u32,
    /// How long the whole run may take, on the injected clock.
    pub wall_clock: Millis,
    /// How many weighted tokens the run may be billed for, over all turns.
    pub tokens: u64,
    /// How many tool calls the run may dispatch.
    pub tool_calls: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            turns: 24,
            wall_clock: Millis::from_millis(30 * 60 * 1_000),
            tokens: 2_000_000,
            tool_calls: 64,
        }
    }
}

impl Limits {
    /// The default bounds.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same bounds with a different turn count.
    #[must_use]
    pub const fn with_turns(mut self, turns: u32) -> Self {
        self.turns = turns;
        self
    }

    /// The same bounds with a different wall-clock budget.
    #[must_use]
    pub const fn with_wall_clock(mut self, wall_clock: Millis) -> Self {
        self.wall_clock = wall_clock;
        self
    }

    /// The same bounds with a different weighted-token budget.
    #[must_use]
    pub const fn with_tokens(mut self, tokens: u64) -> Self {
        self.tokens = tokens;
        self
    }

    /// The same bounds with a different tool-call count.
    #[must_use]
    pub const fn with_tool_calls(mut self, tool_calls: u32) -> Self {
        self.tool_calls = tool_calls;
        self
    }
}

/// Which bound was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// The run used its model calls.
    Turns,
    /// The run used its time.
    WallClock,
    /// The run used its weighted tokens.
    Tokens,
    /// The run used its tool calls.
    ToolCalls,
}

impl Limit {
    /// The dotted name a report and a log line agree on.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Turns => "stop.limit.turns",
            Self::WallClock => "stop.limit.wall_clock",
            Self::Tokens => "stop.limit.tokens",
            Self::ToolCalls => "stop.limit.tool_calls",
        }
    }

    /// The word a sentence uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Turns => "turns",
            Self::WallClock => "wall clock",
            Self::Tokens => "tokens",
            Self::ToolCalls => "tool calls",
        }
    }
}

/// Why a run ended.
///
/// Every exit from [`crate::replen_agent::Agent::run`] is one of these or a
/// [`crate::replen_agent::TurnError`]. There is no path that ends a run without saying which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The model answered. The normal end.
    Answer,
    /// The model ran out of output room.
    Length,
    /// The provider's filter cut the turn off.
    Filtered,
    /// Somebody outside the run asked it to stop.
    Cancelled,
    /// A bound in [`Limits`] was reached.
    Limit {
        /// Which bound.
        which: Limit,
        /// What the run had used, in that bound's unit.
        reached: u64,
        /// What the bound allowed.
        allowed: u64,
    },
    /// The budget refused the next turn's reservation.
    ///
    /// A stop rather than an error: the pool said "not at this size", nothing
    /// was spent on the attempt that did not happen, and a human raising the
    /// pool is the documented answer (`SPEC.md` section 4, rung 5).
    Budget {
        /// The weighted tokens the turn asked to reserve.
        requested: u64,
        /// What the pool could still promise.
        available: u64,
    },
}

impl StopReason {
    /// The dotted name a report and a log line agree on.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Answer => "stop.answer",
            Self::Length => "stop.length",
            Self::Filtered => "stop.filtered",
            Self::Cancelled => "stop.cancelled",
            Self::Limit { which, .. } => which.code(),
            Self::Budget { .. } => "stop.budget",
        }
    }

    /// Whether the model finished what it was asked.
    #[must_use]
    pub const fn is_answer(self) -> bool {
        matches!(self, Self::Answer)
    }

    /// Whether a bound or the budget stopped the run.
    #[must_use]
    pub const fn is_limit(self) -> bool {
        matches!(self, Self::Limit { .. } | Self::Budget { .. })
    }
}

impl core::fmt::Display for StopReason {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Answer => formatter.write_str("the model answered"),
            Self::Length => formatter.write_str("the model ran out of output room"),
            Self::Filtered => formatter.write_str("the provider's filter cut the turn off"),
            Self::Cancelled => formatter.write_str("the run was cancelled"),
            Self::Limit {
                which,
                reached,
                allowed,
            } => write!(
                formatter,
                "the {} limit was reached: {reached} of {allowed}",
                which.label()
            ),
            Self::Budget {
                requested,
                available,
            } => write!(
                formatter,
                "the budget could not reserve {requested} weighted tokens; {available} were \
                 available"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Limit, Limits, StopReason};
    use crate::replen_agent::clock::Millis;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_default_bounds_are_real_numbers() -> Fallible {
        let limits = Limits::default();
        assert_eq!(limits.turns, 24);
        assert_eq!(limits.wall_clock, Millis::from_millis(1_800_000));
        assert_eq!(limits.tokens, 2_000_000);
        assert_eq!(limits.tool_calls, 64);
        assert_eq!(Limits::new(), limits);
        Ok(())
    }

    #[test]
    fn every_bound_can_be_set_on_its_own() -> Fallible {
        let limits = Limits::new()
            .with_turns(2)
            .with_wall_clock(Millis::from_millis(5))
            .with_tokens(7)
            .with_tool_calls(1);
        assert_eq!(limits.turns, 2);
        assert_eq!(limits.wall_clock, Millis::from_millis(5));
        assert_eq!(limits.tokens, 7);
        assert_eq!(limits.tool_calls, 1);
        Ok(())
    }

    #[test]
    fn every_stop_reason_has_a_distinct_code() -> Fallible {
        let reasons = [
            StopReason::Answer,
            StopReason::Length,
            StopReason::Filtered,
            StopReason::Cancelled,
            StopReason::Limit {
                which: Limit::Turns,
                reached: 1,
                allowed: 1,
            },
            StopReason::Limit {
                which: Limit::WallClock,
                reached: 1,
                allowed: 1,
            },
            StopReason::Limit {
                which: Limit::Tokens,
                reached: 1,
                allowed: 1,
            },
            StopReason::Limit {
                which: Limit::ToolCalls,
                reached: 1,
                allowed: 1,
            },
            StopReason::Budget {
                requested: 2,
                available: 1,
            },
        ];
        let mut codes: Vec<&str> = reasons.iter().map(|reason| reason.code()).collect();
        let count = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), count, "two stop reasons share a code");
        for code in codes {
            assert!(code.starts_with("stop."), "`{code}` is not a stop code");
        }
        Ok(())
    }

    #[test]
    fn a_stop_reason_says_what_it_measured() -> Fallible {
        let reason = StopReason::Limit {
            which: Limit::Turns,
            reached: 24,
            allowed: 24,
        };
        let text = reason.to_string();
        assert!(text.contains("turns"), "{text}");
        assert!(text.contains("24 of 24"), "{text}");
        assert!(reason.is_limit());
        assert!(!reason.is_answer());
        assert!(StopReason::Answer.is_answer());
        assert!(!StopReason::Cancelled.is_limit());
        Ok(())
    }
}
