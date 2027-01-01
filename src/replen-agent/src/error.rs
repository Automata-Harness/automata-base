//! The typed failures a run can end with.
//!
//! A run that stopped because a bound was reached, because somebody cancelled
//! it, or because the budget refused the next turn did not fail: it ended, and
//! it ended with a [`crate::replen_agent::StopReason`]. [`TurnError`] is for the other case -
//! the run could not be carried out - and the split is the point of this module.
//! An operator reading a report needs to tell "the model was asked and refused
//! with 400" from "the turn limit stopped us at 24", because the first is a bug
//! and the second is a budget conversation.
//!
//! # Why the provider's error is carried rather than flattened
//!
//! [`crate::replen_provider::Error`] is already a typed taxonomy with stable codes, and
//! the caller that reads a [`TurnError`] usually wants the provider's code:
//! `provider.unsupported_capability` and `provider.refused` call for different
//! repairs. Wrapping it in a string would throw that away, so it is carried
//! whole and [`TurnError::code`] answers the provider's code for it.

use crate::replen_budget::BudgetError;
use crate::replen_context::{CompactionError, ContextError};
use crate::replen_provider::Error as ProviderError;

/// Why a run could not be carried out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnError {
    /// The provider refused, and a retry cannot fix it.
    Provider {
        /// What the provider said. Its own [`ProviderError::code`] is what a
        /// caller branches on.
        error: ProviderError,
    },
    /// Every attempt failed, and the last failure was one a retry could have
    /// fixed.
    ///
    /// Distinct from [`TurnError::Provider`] because the repair is different: a
    /// 400 says the request is wrong, and this says the provider was
    /// unavailable for as long as the policy was willing to wait.
    RetriesExhausted {
        /// How many attempts were made.
        attempts: u32,
        /// The last failure.
        last: ProviderError,
    },
    /// The ledger refused something that is not a budget stop.
    ///
    /// [`BudgetError::Insufficient`] never reaches here: it is
    /// [`crate::replen_agent::StopReason::Budget`], because a pool saying "not at this size"
    /// is an ordinary end. What is left is a bug - an unknown reservation, a
    /// zero reservation, a weight set that contradicts the specification - and a
    /// bug is an error.
    Budget {
        /// The refusal.
        error: BudgetError,
    },
    /// The conversation could not carry a tool result.
    ///
    /// The loop appends the model's turn before it dispatches the calls, so a
    /// result always has a pending call to answer; this is the defence for the
    /// case where it does not.
    Transcript {
        /// What the conversation refused.
        error: ProviderError,
    },
    /// The run was configured in a way it cannot execute.
    Invalid {
        /// What is wrong with the configuration.
        detail: String,
    },
    /// The request could not be compiled from the state the run holds.
    ///
    /// [`ContextError::DoesNotFit`] never reaches here: a required section that
    /// does not fit is a compaction's problem, and it is answered with
    /// [`TurnError::Compaction`]. What is left is a budget that could never
    /// produce a request - a zero total, a required section with a zero share -
    /// which is a configuration mistake rather than a turn that failed.
    Context {
        /// The refusal.
        error: ContextError,
    },
    /// The conversation outgrew its budget and compaction could not repair it.
    ///
    /// [`CompactionError::CannotMakeRoom`] is the one a caller acts on: it names
    /// the section that still does not fit and both numbers, and on every path
    /// this loop can reach it is raised **before any model call**, so a turn
    /// refused this way spent nothing. That is the difference between a budget
    /// and an aspiration.
    ///
    /// The one place that is scoped rather than absolute is `compact`'s second
    /// compile, which runs after `finish` and therefore after the summary call
    /// when the plan needed one. It cannot fire as the code stands:
    /// [`crate::replen_context::Compactor::finish`] measures the compacted transcript with
    /// the same meter and against the same allowance that compile applies, and
    /// nothing between the two moves either, so a `finish` that returned `Ok`
    /// cannot leave a state that `compile` refuses. The refusal would be
    /// reachable only if those two arithmetic paths diverged, which is a bug in
    /// the compactor rather than an ordinary end - so the variant is documented
    /// against the paths that can reach it, and the summary's spend is recorded
    /// before that compile runs (`Run::summary_spends`) in case the belt ever
    /// needs the brace.
    Compaction {
        /// The refusal.
        error: CompactionError,
    },
}

impl TurnError {
    /// The dotted name a report and a log line agree on.
    ///
    /// A name that may be one of two kinds of answer, and the wire field it
    /// fills is a `String`, so a caller branches on the spelling rather than on
    /// a type. One kind is a closed-set code the field may carry: a provider or
    /// transcript failure answers a `provider.*` code, and `ErrorCode::parse`
    /// answers `Some` for `provider.*`, `kernel.*`, `sandbox.*`, `internal.*`
    /// and `protocol.*`, because every one of them is a row of the closed set.
    /// The other is operator vocabulary the field may carry just as well -
    /// `agent.retries_exhausted`, `agent.invalid_run`, the ledger's
    /// `zero-reservation`, the `context.*` and compaction spellings - which
    /// `ErrorCode::parse` answers `None` for the operator spellings, because no
    /// such name is a row of the closed set. So this is not an
    /// [`ErrorCode`](crate::replen_errors::ErrorCode), and it reaches `error.recorded`
    /// **unvalidated**: the wire field is a `String` nothing parses, and
    /// `docs/errors.md`, "Surfaces that are not the model's", says why it stays
    /// one.
    #[must_use]
    pub const fn code(&self) -> &str {
        match self {
            Self::Provider { error } | Self::Transcript { error } => error.code().as_str(),
            Self::RetriesExhausted { .. } => "agent.retries_exhausted",
            Self::Budget { error } => error.code(),
            Self::Invalid { .. } => "agent.invalid_run",
            Self::Context { error } => error.code(),
            Self::Compaction { error } => error.code(),
        }
    }

    /// A configuration refusal, with the detail bounded by the caller.
    #[must_use]
    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::Invalid {
            detail: detail.into(),
        }
    }
}

impl core::fmt::Display for TurnError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Provider { error } => write!(formatter, "the provider failed: {error}"),
            Self::RetriesExhausted { attempts, last } => write!(
                formatter,
                "the provider was retried {attempts} times and never succeeded; the last \
                 failure was: {last}"
            ),
            Self::Budget { error } => write!(formatter, "the ledger refused: {error}"),
            Self::Transcript { error } => {
                write!(
                    formatter,
                    "the conversation refused the tool result: {error}"
                )
            }
            Self::Invalid { detail } => write!(formatter, "the run is not runnable: {detail}"),
            Self::Context { error } => write!(formatter, "the request does not compile: {error}"),
            Self::Compaction { error } => {
                write!(formatter, "the conversation cannot be compacted: {error}")
            }
        }
    }
}

impl std::error::Error for TurnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Provider { error } | Self::Transcript { error } => Some(error),
            Self::RetriesExhausted { last, .. } => Some(last),
            Self::Budget { error } => Some(error),
            Self::Context { error } => Some(error),
            Self::Compaction { error } => Some(error),
            Self::Invalid { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_budget::BudgetError;
    use crate::replen_provider::Error as ProviderError;

    use super::TurnError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_provider_failure_keeps_the_provider_code() -> Fallible {
        let error = TurnError::Provider {
            error: ProviderError::Refused {
                status: 400,
                message: String::from("bad schema"),
            },
        };
        assert_eq!(error.code(), "provider.refused");
        assert!(error.to_string().contains("bad schema"));
        assert!(std::error::Error::source(&error).is_some());
        Ok(())
    }

    #[test]
    fn exhausted_retries_say_how_many_were_made() -> Fallible {
        let error = TurnError::RetriesExhausted {
            attempts: 3,
            last: ProviderError::Server {
                status: 503,
                message: String::from("overloaded"),
            },
        };
        assert_eq!(error.code(), "agent.retries_exhausted");
        let text = error.to_string();
        assert!(text.contains('3'), "{text}");
        assert!(text.contains("503"), "{text}");
        Ok(())
    }

    #[test]
    fn the_recorded_spelling_is_outside_the_closed_set() -> Fallible {
        // `run_one_turn` publishes this string as `error.recorded`'s `code`
        // with nothing parsing it, so the field a client reads is operator
        // vocabulary rather than a closed-set code. That is the fact
        // `docs/protocol.md`'s `failures[].code` row and this type's own doc
        // now state, and the reason a client must not unwrap a parse of the
        // field.
        let error = TurnError::RetriesExhausted {
            attempts: 3,
            last: ProviderError::Server {
                status: 503,
                message: String::from("overloaded"),
            },
        };
        assert_eq!(error.code(), "agent.retries_exhausted");
        assert!(
            crate::replen_errors::ErrorCode::parse(error.code()).is_none(),
            "the closed set must not know a spelling the producer publishes"
        );
        Ok(())
    }

    #[test]
    fn a_ledger_bug_is_an_error_and_keeps_its_code() -> Fallible {
        let error = TurnError::Budget {
            error: BudgetError::ZeroReservation,
        };
        assert_eq!(error.code(), "zero-reservation");
        assert!(std::error::Error::source(&error).is_some());
        Ok(())
    }

    #[test]
    fn an_invalid_run_has_no_source() -> Fallible {
        let error = TurnError::invalid("the model name is empty");
        assert_eq!(error.code(), "agent.invalid_run");
        assert!(std::error::Error::source(&error).is_none());
        assert!(error.to_string().contains("model name"));
        Ok(())
    }
}
