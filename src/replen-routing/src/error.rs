//! The typed refusals routing produces.
//!
//! Two families, and the split is the same one `replen-agent` makes between a
//! `StopReason` and a `TurnError`, for the same reason:
//! "no model is approved for this work" is an ordinary answer that a report can
//! print, and "the catalogue says a model has no context length" is a defect in
//! configuration. The first is [`Rejection`](crate::replen_routing::Rejection) and lives inside
//! a [`Decision`](crate::replen_routing::Decision), because a decision that chose nothing still
//! has something to say. The second is [`RouteError`], because a catalogue that
//! cannot be read is not a decision at all.
//!
//! Nothing here panics and nothing here returns a string to be matched on.
//! [`RouteError::code`] is the closed set of names a report prints, and the
//! provider's own error keeps its own code through [`RouteError::Provider`], the
//! way `replen-agent`'s `TurnError` does.

use crate::replen_budget::BudgetError;
use crate::replen_provider::Error as ProviderError;

use crate::replen_routing::cascade::Attempt;
use crate::replen_routing::catalog::Route;

/// Why routing could not produce a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// The catalogue has no usable entry, and this is every candidate with the
    /// reason it was rejected.
    ///
    /// This is the refusal an unapproved model produces: the entry is present,
    /// it is named by the role, and it is rejected with
    /// [`Reason::ProviderNotApproved`](crate::replen_routing::Reason::ProviderNotApproved).
    /// Carrying the whole list is the difference between "no model" and "no
    /// model, and here is what was tried".
    NoViableRoute {
        /// The role that was asked for.
        role: String,
        /// Every candidate, with the reason it was rejected.
        rejected: Vec<crate::replen_routing::decision::Rejection>,
    },
    /// A catalogue entry leaves out a field routing needs.
    ///
    /// Refused rather than defaulted: a context length that defaulted to zero
    /// would reject every request with a reason nobody could trace back to a
    /// missing key.
    Incomplete {
        /// The catalogue name of the model.
        model: String,
        /// The key that is absent, as `[routing.models]` spells it.
        key: &'static str,
    },
    /// The requested item weight is outside the range routing decides in.
    SizeOutOfRange {
        /// What was asked for.
        size: u8,
        /// The smallest weight.
        min: u8,
        /// The largest weight.
        max: u8,
    },
    /// The ledger refused the reservation for the next model.
    ///
    /// [`BudgetError::Insufficient`] arrives here unchanged rather than being
    /// folded into a routing refusal: the pool said "not at this size", which is
    /// a budget conversation, and the caller's turn loop turns it into its own
    /// stop reason. Nothing was spent on the model that was not asked.
    Budget {
        /// The refusal.
        error: BudgetError,
    },
    /// No adapter is registered for a provider the catalogue names.
    ///
    /// A wiring defect, not a routing one: the catalogue was read, the model was
    /// viable, and nobody can call it. The route is boxed because an error is a
    /// rare path and `Route` carries four strings: keeping it inline would make
    /// every `Result<_, RouteError>` in this crate pay for the one variant that
    /// almost never happens.
    NoProvider {
        /// The route that cannot be reached.
        route: Box<Route>,
    },
    /// A provider refused in a way a different model cannot fix.
    ///
    /// A `400`, a malformed body and a missing capability all fail the same way
    /// on the next model, so falling back would spend twice on one mistake.
    /// Retryable failures - 429, 5xx, a timeout - are the ones that fall back,
    /// and they end here only when the chain runs out.
    Provider {
        /// The route that failed, boxed for the reason [`RouteError::NoProvider`]
        /// gives.
        route: Box<Route>,
        /// What the provider said, keeping its own code.
        error: ProviderError,
    },
    /// Every model in the chain was tried and every one failed retryably.
    Exhausted {
        /// One entry per model tried, in order, with what it cost.
        attempts: Vec<Attempt>,
        /// The last failure.
        last: ProviderError,
    },
}

impl RouteError {
    /// The dotted name a report and a log line agree on.
    #[must_use]
    pub const fn code(&self) -> &str {
        match self {
            Self::NoViableRoute { .. } => "routing.no_viable_route",
            Self::Incomplete { .. } => "routing.incomplete_entry",
            Self::SizeOutOfRange { .. } => "routing.size_out_of_range",
            Self::Budget { error } => error.code(),
            Self::NoProvider { .. } => "routing.no_provider",
            Self::Provider { error, .. } => error.code().as_str(),
            Self::Exhausted { .. } => "routing.exhausted",
        }
    }

    /// The rejections behind a "nothing viable" refusal, empty otherwise.
    ///
    /// A caller that wants to print why every candidate lost reads this rather
    /// than re-deriving it, which is what `models explain` does.
    #[must_use]
    pub fn rejected(&self) -> &[crate::replen_routing::decision::Rejection] {
        match self {
            Self::NoViableRoute { rejected, .. } => rejected,
            _ => &[],
        }
    }
}

impl core::fmt::Display for RouteError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoViableRoute { role, rejected } => write!(
                formatter,
                "no model is viable for role `{role}`: {} candidate(s) rejected",
                rejected.len()
            ),
            Self::Incomplete { model, key } => {
                write!(
                    formatter,
                    "the routing catalogue's entry `{model}` has no `{key}`, and routing \
                     will not guess one"
                )?;
                if *key == "context" {
                    write!(
                        formatter,
                        "; measure it with `replen models probe` or set \
                         `routing.models.{model}.context`"
                    )?;
                }
                Ok(())
            }
            Self::SizeOutOfRange { size, min, max } => write!(
                formatter,
                "an item weight of {size} is outside the range routing decides in, \
                 {min} to {max}"
            ),
            Self::Budget { error } => write!(formatter, "the ledger refused: {error}"),
            Self::NoProvider { route } => write!(
                formatter,
                "the catalogue routes `{}` to provider `{}`, and no adapter is \
                 registered for it",
                route.name(),
                route.provider()
            ),
            Self::Provider { route, error } => write!(
                formatter,
                "model `{}` on provider `{}` failed and the next model cannot fix \
                 it: {error}",
                route.model(),
                route.provider()
            ),
            Self::Exhausted { attempts, last } => write!(
                formatter,
                "every model in the chain failed retryably ({} attempt(s)); the last \
                 failure was: {last}",
                attempts.len()
            ),
        }
    }
}

impl std::error::Error for RouteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Budget { error } => Some(error),
            Self::Provider { error, .. } => Some(error),
            Self::Exhausted { last, .. } => Some(last),
            Self::NoViableRoute { .. }
            | Self::Incomplete { .. }
            | Self::SizeOutOfRange { .. }
            | Self::NoProvider { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_budget::BudgetError;
    use crate::replen_provider::Error as ProviderError;

    use super::RouteError;
    use crate::replen_routing::catalog::Route;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_code_is_distinct() -> Fallible {
        let route = Route::for_test("name", "provider", "model", 1);
        let errors = [
            RouteError::NoViableRoute {
                role: String::from("implementation"),
                rejected: Vec::new(),
            },
            RouteError::Incomplete {
                model: String::from("m"),
                key: "context",
            },
            RouteError::SizeOutOfRange {
                size: 9,
                min: 1,
                max: 6,
            },
            RouteError::Budget {
                error: BudgetError::ZeroReservation,
            },
            RouteError::NoProvider {
                route: Box::new(route.clone()),
            },
            RouteError::Provider {
                route: Box::new(route),
                error: ProviderError::RateLimited { retry_after: None },
            },
            RouteError::Exhausted {
                attempts: Vec::new(),
                last: ProviderError::Server {
                    status: 503,
                    message: String::from("overloaded"),
                },
            },
        ];
        let mut codes: Vec<&str> = errors.iter().map(RouteError::code).collect();
        let count = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), count, "two variants share a code");
        for code in codes {
            assert!(!code.is_empty(), "a code must be printable");
        }
        Ok(())
    }

    #[test]
    fn a_provider_failure_keeps_the_provider_code() -> Fallible {
        let error = RouteError::Provider {
            route: Box::new(Route::for_test("name", "provider", "model", 1)),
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
    fn only_a_no_viable_route_carries_rejections() -> Fallible {
        let empty = RouteError::SizeOutOfRange {
            size: 0,
            min: 1,
            max: 6,
        };
        assert_eq!(empty.rejected().len(), 0);
        let refused = RouteError::NoViableRoute {
            role: String::from("implementation"),
            rejected: Vec::new(),
        };
        assert_eq!(refused.rejected().len(), 0);
        Ok(())
    }
}
