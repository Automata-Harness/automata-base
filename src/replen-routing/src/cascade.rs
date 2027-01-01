//! Falling back across models, and paying for each one that was reached.
//!
//! # Why this is not a `Provider` decorator
//!
//! The obvious shape is a `Provider` that wraps a list of providers and tries
//! the next one when the first fails. It is also the shape with the budget bug
//! in it: the caller reserved once, the decorator silently spent twice, and the
//! ledger's arithmetic is now a lie that no report can detect. A decorator
//! cannot fix it, because the reservation belongs to the caller and the second
//! model call belongs to the decorator.
//!
//! So the cascade owns both halves. Every model it reaches is reserved for
//! first and settled after, exactly the way `replen-agent`'s turn loop does it for
//! a retry of the *same* model - and the reason is the same sentence: the
//! provider bills for the call, so the pool must have promised it. A model whose
//! request never left the process is released instead, because nothing was
//! spent on the attempt that did not happen.
//!
//! The two layers answer two different questions and neither subsumes the other:
//! `replen-agent` retries one model under a backoff, and this crate moves to a
//! different model when the first is unavailable. A caller that wants both runs
//! the loop, and the loop asks this crate for the chain.
//!
//! # What falls back, and what does not
//!
//! [`crate::replen_provider::Error::retryable`] is the classification, and it is the
//! provider's own: a 429, a 5xx and a timeout fall back, and a 400, a malformed
//! body or a missing capability do not. That is not a second opinion about what
//! a 429 means - it is the one the adapter already published - and the
//! consequence is the right one: a mistake in the request is not repeated
//! against a second vendor at full price.
//!
//! # What a caller gets back
//!
//! [`Outcome`] carries the completion and one [`Attempt`] per model tried, in
//! order, each with what it cost and what it said. [`Outcome::used`] is the
//! model that actually answered - which is the fact a redispatch has to name,
//! and the fact a report that only said "the run succeeded" would lose.
//!
//! # What the event log needs, and what this crate does not do
//!
//! The item's review checklist asks that "the reason for a choice is in the
//! event log", and this crate produces every field of it without writing a row.
//! That is the same split `replen-agent` documents for `TurnRecord`: the loop
//! produces the facts and the daemon appends them, because `replen-events` is not a
//! dependency of either.
//!
//! What the trail gives a writer, field for field:
//!
//! - [`Attempt::route`] answers `provider()` and `model()`, which are
//!   `Payload::ModelCallStarted`'s two identifying fields;
//! - [`Attempt::spend`] carries `replen-budget`'s own [`Settlement`], which is
//!   `Payload::BudgetSettled`'s body already;
//! - [`Attempt::outcome`] says whether the model answered, was refused before
//!   the request was sent, or failed mid-stream - the three cases a report has
//!   to tell apart, since only the third bills for a partial turn;
//! - [`Decision::reason`] is the sentence no existing payload carries: why this
//!   model and not another. Appending it needs a payload kind of its own, which
//!   is `replen-events`' change to make and not this item's.

use std::collections::BTreeMap;

use crate::replen_budget::{Attribution, BudgetError, Ledger, PoolConfig, Settlement};
use crate::replen_provider::{Completion, CompletionRequest, Error as ProviderError, Provider};

use crate::replen_routing::catalog::Route;
use crate::replen_routing::decision::Decision;
use crate::replen_routing::error::RouteError;

/// One credit, at the default pool's denomination: one ordinary agent turn.
///
/// Read out of `replen-budget` rather than written here as a number, so the amount
/// this crate reserves and the credit the pool counts are the same figure by
/// construction. `SPEC.md` section 6: "A credit is one ordinary agent turn."
#[must_use]
pub fn one_turn() -> u64 {
    PoolConfig::default().tokens_per_credit()
}

/// What one model call cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spend {
    /// The request reached the provider, and this is what it was charged.
    Charged(Settlement),
    /// The request never reached the provider, so the pool got everything back.
    Released,
}

impl Spend {
    /// The weighted tokens this attempt cost, zero when nothing was spent.
    #[must_use]
    pub const fn charged(&self) -> u64 {
        match self {
            Self::Charged(settlement) => settlement.actual,
            Self::Released => 0,
        }
    }

    /// The settlement, when there was one.
    #[must_use]
    pub const fn settlement(&self) -> Option<&Settlement> {
        match self {
            Self::Charged(settlement) => Some(settlement),
            Self::Released => None,
        }
    }
}

/// How one attempt at one model ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptOutcome {
    /// The model answered, and its answer is the outcome's completion.
    Answered,
    /// The provider refused before the request was sent.
    ///
    /// Nothing was billed, which is why the spend is [`Spend::Released`]: the
    /// capability check, the unknown model and the malformed request all happen
    /// before a byte goes out.
    Refused {
        /// What the provider said.
        error: ProviderError,
    },
    /// The stream failed after it started.
    ///
    /// The tokens that arrived were billed, so the spend is
    /// [`Spend::Charged`]: a turn that failed halfway is not a free turn.
    Failed {
        /// What the provider said.
        error: ProviderError,
    },
}

impl AttemptOutcome {
    /// The failure, when there was one.
    #[must_use]
    pub const fn error(&self) -> Option<&ProviderError> {
        match self {
            Self::Answered => None,
            Self::Refused { error } | Self::Failed { error } => Some(error),
        }
    }

    /// Whether this attempt produced the answer.
    #[must_use]
    pub const fn answered(&self) -> bool {
        matches!(self, Self::Answered)
    }
}

/// One model tried, what it did, and what it cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    route: Route,
    outcome: AttemptOutcome,
    spend: Spend,
}

impl Attempt {
    /// The model that was tried.
    #[must_use]
    pub const fn route(&self) -> &Route {
        &self.route
    }

    /// How it ended.
    #[must_use]
    pub const fn outcome(&self) -> &AttemptOutcome {
        &self.outcome
    }

    /// What it cost.
    #[must_use]
    pub const fn spend(&self) -> &Spend {
        &self.spend
    }

    /// The weighted tokens this attempt was charged.
    #[must_use]
    pub const fn charged(&self) -> u64 {
        self.spend.charged()
    }
}

/// A model call that was answered, with the whole trail behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    completion: Completion,
    used: Route,
    attempts: Vec<Attempt>,
}

impl Outcome {
    /// What the model said.
    #[must_use]
    pub const fn completion(&self) -> &Completion {
        &self.completion
    }

    /// Every model tried, in order, ending with the one that answered.
    ///
    /// Non-empty by construction: an outcome exists only when an attempt
    /// answered, and that attempt is the last one in the trail.
    #[must_use]
    pub fn attempts(&self) -> &[Attempt] {
        &self.attempts
    }

    /// The model that actually answered.
    ///
    /// This is the fact a redispatch has to name. It is the last model tried,
    /// not the first, because the first is the model routing *wanted* and this
    /// is the model that ran. It is stored rather than read off the end of the
    /// trail so that no accessor has an impossible case to panic over; the two
    /// are set from one route in one constructor, so they cannot disagree, and
    /// `the_used_model_is_the_last_attempt` holds them to it.
    #[must_use]
    pub const fn used(&self) -> &Route {
        &self.used
    }

    /// How many models were tried before one answered, counting the one.
    #[must_use]
    pub const fn tried(&self) -> usize {
        self.attempts.len()
    }

    /// Whether a fallback happened.
    #[must_use]
    pub const fn fell_back(&self) -> bool {
        self.attempts.len() > 1
    }

    /// The weighted tokens the whole cascade cost.
    #[must_use]
    pub fn spent(&self) -> u64 {
        self.attempts.iter().map(Attempt::charged).sum()
    }
}

/// Where a route's provider comes from.
///
/// A trait rather than a `&dyn Provider` per route so that the caller can keep
/// one registry and the cascade can ask it by name: the catalogue decides which
/// provider a model belongs to, and this decides whether an adapter exists for
/// it.
pub trait ProviderSet {
    /// The adapter for `route`'s provider, when one is registered.
    fn provider(&self, route: &Route) -> Option<&dyn Provider>;
}

/// A registry of adapters by provider name.
#[derive(Clone, Default)]
pub struct Registry<'a> {
    providers: BTreeMap<&'a str, &'a dyn Provider>,
}

impl<'a> Registry<'a> {
    /// An empty registry: no provider can be reached.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same registry with one more adapter.
    #[must_use]
    pub fn with(mut self, provider: &'a str, adapter: &'a dyn Provider) -> Self {
        self.providers.insert(provider, adapter);
        self
    }

    /// How many adapters are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.providers.len()
    }

    /// Whether no adapter is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}

impl ProviderSet for Registry<'_> {
    fn provider(&self, route: &Route) -> Option<&dyn Provider> {
        self.providers.get(route.provider()).copied()
    }
}

/// One model call, tried across the decision's chain until one answers.
#[derive(Clone)]
pub struct Cascade<'a> {
    decision: &'a Decision,
    providers: &'a dyn ProviderSet,
    budget: &'a Ledger,
    who: Attribution,
    reserve: u64,
}

impl<'a> Cascade<'a> {
    /// A cascade over `decision`, spending from `budget` on behalf of `who`.
    ///
    /// The default reservation is [`one_turn`], one credit at `SPEC.md` section
    /// 6's denomination, because that is what "one ordinary agent turn" means
    /// and it is what the turn loop reserves too.
    #[must_use]
    pub fn new(
        decision: &'a Decision,
        providers: &'a dyn ProviderSet,
        budget: &'a Ledger,
        who: Attribution,
    ) -> Self {
        Self {
            decision,
            providers,
            budget,
            who,
            reserve: one_turn(),
        }
    }

    /// The same cascade, reserving `reserve` weighted tokens per model call.
    #[must_use]
    pub const fn with_reserve(mut self, reserve: u64) -> Self {
        self.reserve = reserve;
        self
    }

    /// The chain that will be tried.
    #[must_use]
    pub fn chain(&self) -> &[Route] {
        self.decision.chain()
    }

    /// Try each model in turn until one answers.
    ///
    /// `request` is cloned per attempt and its model replaced with the route's,
    /// so the caller states everything except which model, which is the one
    /// thing routing decides.
    ///
    /// # Errors
    ///
    /// [`RouteError::NoViableRoute`] when the chain is empty,
    /// [`RouteError::NoProvider`] when no adapter is registered for a provider
    /// the catalogue names, [`RouteError::Budget`] when the pool refuses a
    /// reservation, [`RouteError::Provider`] when a model fails in a way the
    /// next one cannot fix, and [`RouteError::Exhausted`] when every model in
    /// the chain failed retryably.
    pub fn run(&self, request: &CompletionRequest) -> Result<Outcome, RouteError> {
        self.decision.require()?;
        if self.reserve == 0 {
            return Err(RouteError::Budget {
                error: BudgetError::ZeroReservation,
            });
        }
        let mut attempts: Vec<Attempt> = Vec::with_capacity(self.decision.chain().len());
        for route in self.decision.chain() {
            let provider =
                self.providers
                    .provider(route)
                    .ok_or_else(|| RouteError::NoProvider {
                        route: Box::new(route.clone()),
                    })?;

            // Reserved before the provider is reached, so the pool has promised
            // what the call will cost. A refusal here is a budget stop, not a
            // routing one, and nothing was spent on the model not asked.
            let reservation = self
                .budget
                .reserve(self.who.clone(), self.reserve)
                .map_err(|error| RouteError::Budget { error })?;

            let mut attempt_request = request.clone();
            route.model().clone_into(&mut attempt_request.model);

            let mut stream = match provider.stream(&attempt_request) {
                Ok(stream) => stream,
                Err(error) => {
                    // The request never left the process: release the whole
                    // reservation, because a refusal that cost nothing must not
                    // be recorded as a spend.
                    self.budget
                        .release(reservation)
                        .map_err(|error| RouteError::Budget { error })?;
                    // The same rule as the mid-stream arm below, and for the
                    // same reason: a malformed body is deterministic, so it is
                    // the provider's fault and not a transient condition. A
                    // pre-call `provider.bad_response` - a request body that
                    // cannot be serialised - must not be charged to a second
                    // provider. A 429, a 5xx and a dropped connection stay
                    // retryable and do fall back.
                    let fatal =
                        !error.retryable() || matches!(error, ProviderError::BadResponse { .. });
                    attempts.push(Attempt {
                        route: route.clone(),
                        outcome: AttemptOutcome::Refused {
                            error: error.clone(),
                        },
                        spend: Spend::Released,
                    });
                    if fatal {
                        return Err(RouteError::Provider {
                            route: Box::new(route.clone()),
                            error,
                        });
                    }
                    continue;
                }
            };

            let result = stream.complete();
            // The partial turn is read before the stream is dropped: a stream
            // that failed halfway still assembled the tokens it was billed for.
            let completion = stream.completion();
            drop(stream);

            // Settled at what arrived, on every path that opened a stream. This
            // is the sentence the item's first property turns into code: a
            // fallback is a spend, so it settles exactly like a first attempt.
            let settlement = self
                .budget
                .settle(reservation, budget_usage(completion.usage))
                .map_err(|error| RouteError::Budget { error })?;

            match result {
                Ok(_) => {
                    attempts.push(Attempt {
                        route: route.clone(),
                        outcome: AttemptOutcome::Answered,
                        spend: Spend::Charged(settlement),
                    });
                    return Ok(Outcome {
                        completion,
                        used: route.clone(),
                        attempts,
                    });
                }
                Err(error) => {
                    // A malformed body is deterministic: the same request
                    // against another vendor does not make it parseable, so it
                    // is fatal even though the provider calls
                    // `provider.bad_response` retryable. `retryable` answers
                    // "may the same request be retried once"; a model fallback
                    // is a different question, and this crate's contract is
                    // that a malformed body does not fall back. The other
                    // mid-stream failures - a dropped connection, a 5xx inside
                    // the stream - stay retryable and do fall back.
                    let fatal =
                        !error.retryable() || matches!(error, ProviderError::BadResponse { .. });
                    attempts.push(Attempt {
                        route: route.clone(),
                        outcome: AttemptOutcome::Failed {
                            error: error.clone(),
                        },
                        spend: Spend::Charged(settlement),
                    });
                    if fatal {
                        return Err(RouteError::Provider {
                            route: Box::new(route.clone()),
                            error,
                        });
                    }
                }
            }
        }

        let last = attempts
            .last()
            .and_then(|attempt| attempt.outcome().error().cloned())
            .ok_or_else(|| RouteError::NoViableRoute {
                role: self.decision.criteria().role().to_owned(),
                rejected: self.decision.rejected().to_vec(),
            })?;
        Err(RouteError::Exhausted { attempts, last })
    }
}

/// The provider's usage in the ledger's vocabulary.
///
/// Field for field, and deliberately a copy rather than a conversion: neither
/// crate owns the other, and `replen-agent` has the same five lines for the same
/// reason. A shared type would be the right answer if one crate owned both
/// vocabularies, and no crate does.
const fn budget_usage(usage: crate::replen_provider::Usage) -> crate::replen_budget::Usage {
    crate::replen_budget::Usage {
        input: usage.input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        output: usage.output,
        reasoning: usage.reasoning,
        reported_cost_micros: usage.reported_cost_micros,
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_budget::{Attribution, Ledger, PoolConfig};
    use crate::replen_core::SessionId;

    use super::{Cascade, Spend};
    use crate::replen_routing::catalog::Route;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn one_turn_is_a_credit_of_the_default_pool() -> Fallible {
        assert_eq!(super::one_turn(), PoolConfig::default().tokens_per_credit());
        assert_eq!(super::one_turn(), 250_000);
        Ok(())
    }

    #[test]
    fn a_released_spend_charges_nothing() -> Fallible {
        assert_eq!(Spend::Released.charged(), 0);
        assert!(Spend::Released.settlement().is_none());
        Ok(())
    }

    #[test]
    fn a_cascade_with_no_chain_refuses_before_it_reserves() -> Fallible {
        let ledger = Ledger::new(PoolConfig::new(4, 100_000)?);
        let who = Attribution::new(SessionId::parse("sess_0000000000000000000000000a")?, "test")?;
        let decision = crate::replen_routing::decision::Decision::new(
            crate::replen_routing::criteria::Criteria::new("implementation", 1)?,
            Vec::new(),
            vec![crate::replen_routing::decision::Rejection::role_not_configured("implementation")],
        );
        let providers = super::Registry::new();
        let cascade = Cascade::new(&decision, &providers, &ledger, who);
        let request = crate::replen_provider::CompletionRequest::new("unused");
        let error = cascade.run(&request).err().ok_or("nothing was refused")?;
        assert_eq!(error.code(), "routing.no_viable_route");
        assert_eq!(ledger.snapshot().live, 0, "no reservation may survive");
        Ok(())
    }

    #[test]
    fn a_zero_reservation_is_refused() -> Fallible {
        let ledger = Ledger::new(PoolConfig::new(4, 100_000)?);
        let who = Attribution::new(SessionId::parse("sess_0000000000000000000000000a")?, "test")?;
        let decision = crate::replen_routing::decision::Decision::new(
            crate::replen_routing::criteria::Criteria::new("implementation", 1)?,
            vec![Route::for_test("a", "p", "m", 1)],
            Vec::new(),
        );
        let providers = super::Registry::new();
        let cascade = Cascade::new(&decision, &providers, &ledger, who).with_reserve(0);
        let request = crate::replen_provider::CompletionRequest::new("unused");
        let error = cascade.run(&request).err().ok_or("nothing was refused")?;
        assert_eq!(error.code(), "zero-reservation");
        Ok(())
    }
}
