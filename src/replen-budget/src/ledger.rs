//! The pool, the reservation, and the two operations that move credits.
//!
//! # The shape
//!
//! One [`Ledger`] owns one global pool. The pool's size is
//! [`PoolConfig::credits`] credits of [`PoolConfig::tokens_per_credit`] weighted
//! tokens each, which by default is 90 credits of `250_000`: `22_500_000` weighted
//! tokens, one ordinary agent turn per credit, and about `5_625_000` fresh input
//! tokens at the default weights.
//!
//! A reservation is a ceiling, not a debit. [`Ledger::reserve`] takes the worst
//! case before anything is dispatched and either holds the whole amount or
//! holds nothing at all. [`Ledger::settle`] then charges what was measured and
//! returns the rest. [`Ledger::release`] returns everything, for a run that
//! never happened.
//!
//! # The invariant, stated exactly
//!
//! Write `committed` for `spent + live reservations`. The ledger maintains two
//! statements, and they are different statements:
//!
//! 1. **Every admitted reservation kept `committed <= capacity` at the moment it
//!    was admitted.** [`Ledger::reserve`] computes `available = capacity -
//!    committed` and refuses anything larger. The check and the mutation happen
//!    under one lock, so no second reservation can slip between them.
//! 2. **The only way `committed` exceeds `capacity` is a recorded overrun**, and
//!    then the excess is exactly [`Snapshot::deficit`]. This is what
//!    [`Ledger::settle`] does with a settlement larger than its reservation: it
//!    charges the whole amount, the pool goes into deficit, and every further
//!    reservation is refused until a human raises the pool.
//!
//! # Why an overrun is charged in full and never capped
//!
//! `replen-store`'s budget projection records an overrun rather than refusing it,
//! for a reason it states itself: "refusing it would leave the spend
//! unrecorded, which is the one outcome an audit cannot tolerate". A ledger that
//! capped the charge at the reservation would be the same defect one layer down:
//! the projection would carry an `actual` that the pool never paid, and the two
//! would disagree about the same fact. So the overrun is charged in full, the
//! pool goes into deficit, and the deficit is reported. What the ledger refuses
//! is not the fact but the *next* loan: `available` is zero while a deficit
//! exists, so an overrun cannot be compounded. Raising the pool is a human
//! decision (`SPEC.md` section 4, rung 5), which is why there is no method here
//! that tops it up.
//!
//! # Concurrency
//!
//! [`Ledger`] is `Send + Sync` and every operation takes `&self`. The state is
//! behind a [`Mutex`], which is the whole of the design: there is no lock-free
//! scheme to reason about, no read-modify-write outside the lock, and no
//! operation that observes the pool twice. The proof that the property holds is
//! a real one - sixteen threads on a [`Barrier`](std::sync::Barrier), all
//! racing for the same credits - in `tests/concurrency.rs`, and it is a test
//! about threads rather than about an interleaving, because "concurrent" means
//! threads.
//!
//! # Child grants
//!
//! [`Ledger::grant`] carves a child reservation out of a parent's outstanding
//! amount. It is a *transfer*, not a new loan: `live` is unchanged, so a child
//! can never widen the pool, and a grant larger than the parent's remainder is
//! [`BudgetError::GrantExceedsParent`]. When the child settles or is released,
//! its remainder goes back to the parent rather than to the pool, and only the
//! parent's own completion returns anything to the pool. If the parent is
//! already gone, the remainder simply stays in the pool.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::replen_core::{ItemId, PlanId, SessionId};

use crate::replen_budget::attribution::{Attribution, Charge};
use crate::replen_budget::error::BudgetError;
use crate::replen_budget::price::{Money, PriceTable};
use crate::replen_budget::weights::{Usage, Weights};

/// How many settled turns the ledger keeps for a per-turn view.
///
/// The totals are running aggregates and cover every settlement; only the
/// per-turn rows are bounded, and [`Report::turns_dropped`] says how many fell
/// out of the window. A daemon can run for months, and an unbounded list of
/// every model call is a leak with a nice name.
pub const TURN_HISTORY: usize = 512;

/// The token classes and the weighted charge of a set of turns.
///
/// One type for a model, an agent, a session and the whole pool, so a report
/// never sums two numbers itself: the ledger is the only place that adds a
/// turn to a total.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Totals {
    /// How many model calls settled.
    pub turns: u64,
    /// Prompt tokens, cached reads and writes included.
    pub input: u64,
    /// Prompt tokens served from a cache.
    pub cache_read: u64,
    /// Prompt tokens written to a cache.
    pub cache_write: u64,
    /// Output tokens, reasoning included.
    pub output: u64,
    /// Reasoning tokens, a subset of [`Totals::output`].
    pub reasoning: u64,
    /// The weighted tokens the pool charged.
    pub weighted: u64,
    /// The money this total bills, when every contributing turn is priced.
    ///
    /// [`None`] means the total is `unknown`: at least one turn had no price,
    /// or nothing settled yet. It is never a partial sum, because a partial sum
    /// presented as a total is a wrong number that looks right. A priced total
    /// of zero is `Some(Money::ZERO)`, the bill that says the work was free.
    pub money: Option<Money>,
    /// How many contributing turns carried a price.
    pub priced_turns: u64,
    /// How many contributing turns carried none, which is why [`Totals::money`]
    /// is [`None`] when this is non-zero.
    pub unpriced_turns: u64,
}

impl Totals {
    /// Add one settled turn.
    fn add(&mut self, usage: Usage, weighted: u64, money: Option<Money>) {
        self.turns = self.turns.saturating_add(1);
        self.input = self.input.saturating_add(usage.input);
        self.cache_read = self.cache_read.saturating_add(usage.cache_read);
        self.cache_write = self.cache_write.saturating_add(usage.cache_write);
        self.output = self.output.saturating_add(usage.output);
        self.reasoning = self.reasoning.saturating_add(usage.reasoning);
        self.weighted = self.weighted.saturating_add(weighted);
        if let Some(amount) = money {
            self.priced_turns = self.priced_turns.saturating_add(1);
            if self.unpriced_turns == 0 {
                self.money = Some(self.money.unwrap_or(Money::ZERO).add(amount));
            }
        } else {
            self.unpriced_turns = self.unpriced_turns.saturating_add(1);
            // One unpriced turn makes the total unknown, and nothing that
            // settles afterwards can make it known again: a total that
            // dropped an unpriced turn would be a partial sum.
            self.money = None;
        }
    }

    /// Merge another total into this one, preserving money exactness.
    const fn merge(&mut self, other: &Self) {
        let old_turns = self.turns;
        self.turns = self.turns.saturating_add(other.turns);
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.output = self.output.saturating_add(other.output);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
        self.weighted = self.weighted.saturating_add(other.weighted);
        self.priced_turns = self.priced_turns.saturating_add(other.priced_turns);
        self.unpriced_turns = self.unpriced_turns.saturating_add(other.unpriced_turns);
        self.money = match (self.money, other.money) {
            (None, Some(b)) if old_turns == 0 => Some(b),
            (Some(a), Some(b)) if self.unpriced_turns == 0 => Some(a.add(b)),
            _ => None,
        };
    }

    /// Whether nothing has settled into this total.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.turns == 0
    }
}

/// The routing decision the daemon recorded for one attribution.
///
/// The model is what the ledger was told to bill the run's settlements to; the
/// reason is the routing crate's own sentence when the caller had one. A
/// missing reason is stored as `None` and drawn as "not recorded", never
/// invented here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteRecord {
    /// Who the run belonged to.
    pub attribution: Attribution,
    /// The model the run was started on.
    pub model: String,
    /// The provider the model is reached through, when the caller named one.
    pub provider: Option<String>,
    /// Why this model, in the routing decision's own words.
    pub reason: Option<String>,
    /// The model the decision fell back to, when it needed one.
    pub fallback: Option<String>,
}

/// One settled model call, as the ledger recorded it.
///
/// The usage and the weighted charge are the ledger's; the model and the reason
/// are the routing the caller recorded before the run. A settlement whose
/// attribution never recorded a route carries `model: None`, and the report
/// draws `model ?` rather than guessing one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TurnRecord {
    /// The ledger-local turn number, from one, which is what a row prints.
    pub index: u64,
    /// The session the settlement belonged to.
    pub session: SessionId,
    /// The agent the settlement belonged to.
    pub agent: String,
    /// The plan, when the work belonged to one.
    pub plan: Option<PlanId>,
    /// The item, when the work belonged to one.
    pub item: Option<ItemId>,
    /// The model the run was routed to, when a route was recorded.
    pub model: Option<String>,
    /// Pricing provenance for this call: `endpoint`, `config`,
    /// `provider_discovery`, `models_dev` or unknown when no price was resolved.
    pub price_source: Option<String>,
    /// The provider, when the route named one.
    pub provider: Option<String>,
    /// The routing reason, when the caller recorded one.
    pub reason: Option<String>,
    /// The provider's usage for the call.
    pub usage: Usage,
    /// The weighted tokens the pool charged.
    pub weighted: u64,
    /// What the call cost in money, when its model carried a price.
    ///
    /// [`None`] is `unknown`, not zero: the model had no price record, so the
    /// ledger cannot say what the call cost. A priced call of zero tokens is
    /// `Some(Money::ZERO)`.
    pub money: Option<Money>,
    /// The reservation the call held when it settled.
    pub reserved: u64,
    /// How far the charge exceeded the reservation.
    pub overrun: u64,
}

/// The spend the pool reports for one session, and for everything under it.
///
/// Every total here is the ledger's own addition. A client prints the numbers;
/// it does not add two turns together, because a client that did could disagree
/// with the pool about the same bill.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Report {
    /// The session this report is scoped to, or `None` for the whole ledger.
    pub session: Option<SessionId>,
    /// The pool as a reservation sees it.
    pub snapshot: Snapshot,
    /// Every settled turn in scope, in settlement order.
    pub totals: Totals,
    /// The per-model totals in scope, in model order.
    pub models: Vec<(Option<String>, Totals)>,
    /// The per-agent totals in scope, in agent order.
    pub agents: Vec<(String, Totals)>,
    /// The per-session totals, whole-ledger reports only, in session order.
    pub sessions: Vec<(SessionId, Totals)>,
    /// The per-model totals of each session, for a scoped view.
    pub session_models: Vec<(SessionId, Option<String>, Totals)>,
    /// The per-agent totals of each session, for a scoped view.
    pub session_agents: Vec<(SessionId, String, Totals)>,
    /// The models each agent was billed to in scope, from the all-turn tally.
    ///
    /// This is a separate aggregate, not a fold over [`Report::turns`]: the
    /// per-turn window is bounded at [`TURN_HISTORY`], and an agent whose only
    /// turn on a model has fallen out of it still names that model here.
    pub agent_models: Vec<(String, Option<String>, Totals)>,
    /// Every route the daemon recorded in scope, in record order.
    pub routes: Vec<RouteRecord>,
    /// Billed hidden calls (title, summary, compaction), in bucket order.
    pub hidden: Vec<(HiddenKind, Totals)>,
    /// The settled turns in scope, newest last, capped at [`TURN_HISTORY`].
    pub turns: Vec<TurnRecord>,
    /// How many turns in scope passed through the ledger.
    pub turns_total: u64,
    /// How many of them fell out of the bounded per-turn window.
    pub turns_dropped: u64,
}

/// Hidden model calls billed to a session but not shown as conversation turns:
/// title generation, summary repair and compaction.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum HiddenKind {
    /// First-prompt session topic generation.
    Title,
    /// Compaction summary and repair summaries.
    Summary,
    /// Compaction repair calls that changed the conversation boundary.
    Compaction,
}

impl HiddenKind {
    /// Every hidden-call bucket, in report order.
    pub const ALL: [Self; 3] = [Self::Title, Self::Summary, Self::Compaction];

    /// The wire word for this bucket.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Summary => "summary",
            Self::Compaction => "compaction",
        }
    }
}

/// The state behind one key of the aggregates.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
struct Aggregates {
    totals: Totals,
    models: BTreeMap<Option<String>, Totals>,
    agents: BTreeMap<String, Totals>,
    sessions: BTreeMap<SessionId, Totals>,
    session_models: BTreeMap<(SessionId, Option<String>), Totals>,
    session_agents: BTreeMap<(SessionId, String), Totals>,
    agent_models: BTreeMap<(String, Option<String>), Totals>,
    session_agent_models: BTreeMap<(SessionId, String, Option<String>), Totals>,
    turns: VecDeque<TurnRecord>,
    turns_total: u64,
    turns_dropped: u64,
}

impl Aggregates {
    /// Fold one settled turn into every total that covers it.
    fn record(&mut self, turn: &TurnRecord) {
        self.totals.add(turn.usage, turn.weighted, turn.money);
        self.models.entry(turn.model.clone()).or_default().add(
            turn.usage,
            turn.weighted,
            turn.money,
        );
        self.agents.entry(turn.agent.clone()).or_default().add(
            turn.usage,
            turn.weighted,
            turn.money,
        );
        self.sessions
            .entry(turn.session)
            .or_default()
            .add(turn.usage, turn.weighted, turn.money);
        self.session_models
            .entry((turn.session, turn.model.clone()))
            .or_default()
            .add(turn.usage, turn.weighted, turn.money);
        self.session_agents
            .entry((turn.session, turn.agent.clone()))
            .or_default()
            .add(turn.usage, turn.weighted, turn.money);
        self.agent_models
            .entry((turn.agent.clone(), turn.model.clone()))
            .or_default()
            .add(turn.usage, turn.weighted, turn.money);
        self.session_agent_models
            .entry((turn.session, turn.agent.clone(), turn.model.clone()))
            .or_default()
            .add(turn.usage, turn.weighted, turn.money);
        self.turns_total = self.turns_total.saturating_add(1);
        self.turns.push_back(turn.clone());
        while self.turns.len() > TURN_HISTORY {
            self.turns.pop_front();
            self.turns_dropped = self.turns_dropped.saturating_add(1);
        }
    }

    /// The report over every turn.
    fn report(&self, session: Option<SessionId>, snapshot: Snapshot) -> Report {
        let in_scope = |turn: &TurnRecord| session.is_none_or(|wanted| turn.session == wanted);
        let totals = session.map_or(self.totals, |wanted| {
            self.sessions.get(&wanted).copied().unwrap_or_default()
        });
        let models = session.map_or_else(
            || {
                self.models
                    .iter()
                    .map(|(model, totals)| (model.clone(), *totals))
                    .collect()
            },
            |wanted| {
                self.session_models
                    .iter()
                    .filter(|((at, _), _)| *at == wanted)
                    .map(|((_, model), totals)| (model.clone(), *totals))
                    .collect()
            },
        );
        let agents = session.map_or_else(
            || {
                self.agents
                    .iter()
                    .map(|(agent, totals)| (agent.clone(), *totals))
                    .collect()
            },
            |wanted| {
                self.session_agents
                    .iter()
                    .filter(|((at, _), _)| *at == wanted)
                    .map(|((_, agent), totals)| (agent.clone(), *totals))
                    .collect()
            },
        );
        let agent_models = session.map_or_else(
            || {
                self.agent_models
                    .iter()
                    .map(|((agent, model), totals)| (agent.clone(), model.clone(), *totals))
                    .collect()
            },
            |wanted| {
                self.session_agent_models
                    .iter()
                    .filter(|((at, _, _), _)| *at == wanted)
                    .map(|((_, agent, model), totals)| (agent.clone(), model.clone(), *totals))
                    .collect()
            },
        );
        let turns: Vec<TurnRecord> = self
            .turns
            .iter()
            .filter(|turn| in_scope(turn))
            .cloned()
            .collect();
        let turns_total = match session {
            Some(_) => totals.turns,
            None => self.turns_total,
        };
        let turns_dropped = match session {
            Some(_) => {
                // A scoped window counts what the whole window dropped from
                // this session: the difference between what the session settled
                // and what the bounded list still holds.
                turns_total.saturating_sub(u64::try_from(turns.len()).unwrap_or(u64::MAX))
            }
            None => self.turns_dropped,
        };
        Report {
            session,
            snapshot,
            totals,
            models,
            agents,
            sessions: self.sessions.iter().map(|(id, t)| (*id, *t)).collect(),
            session_models: self
                .session_models
                .iter()
                .map(|((session, model), totals)| (*session, model.clone(), *totals))
                .collect(),
            session_agents: self
                .session_agents
                .iter()
                .map(|((session, agent), totals)| (*session, agent.clone(), *totals))
                .collect(),
            agent_models,
            routes: Vec::new(),
            hidden: Vec::new(),
            turns,
            turns_total,
            turns_dropped,
        }
    }
}

/// Which reservation a handle refers to.
///
/// A sequence number, local to the ledger that minted it. It is not a
/// harness-wide identifier: `replen-core` mints those from a clock, and nothing
/// here reads a clock. Two ledgers both have a reservation `res-0`, which is why
/// the number alone cannot identify a handle: [`Reservation`] also carries the
/// [`LedgerId`] of the pool that minted it, and a handle carried to the wrong
/// ledger is refused by [`Ledger::settle`] rather than mistaken for a live one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReservationId(u64);

impl ReservationId {
    /// The identifier with that sequence number.
    ///
    /// Public because a record or a log line may name a reservation by its
    /// number; nothing about it is secret, and nothing about it grants a right.
    #[must_use]
    pub const fn new(index: u64) -> Self {
        Self(index)
    }

    /// The sequence number.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.0
    }
}

impl core::fmt::Display for ReservationId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "res-{}", self.0)
    }
}

impl core::fmt::Debug for ReservationId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(self, f)
    }
}

/// The identity of one pool, minted when the pool is created.
///
/// A [`ReservationId`] is a sequence number local to the pool that minted it,
/// so two pools both mint `res-0`; the number cannot tell their handles apart.
/// A [`Reservation`] carries this identity with it, and every operation that
/// accepts a handle checks the identity under the lock before it reads or
/// removes a node, so a handle carried to another ledger is refused instead of
/// claiming a stranger's live reservation.
///
/// The identity is minted from a process-local counter, not from a clock, for
/// the same reason the sequence number is: nothing in this crate reads a clock.
/// A [`Reservation`] is not serialised and not [`Clone`], so it never outlives
/// the process that minted it, and a counter that starts at zero in every
/// process keeps the live pools of one process apart, which is every pool a
/// handle can meet.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LedgerId(u64);

impl LedgerId {
    /// The next unused identity.
    fn mint() -> Self {
        Self(NEXT_LEDGER.fetch_add(1, Ordering::Relaxed))
    }

    /// The counter value.
    ///
    /// Public because a record or a log line may name the pool a settlement
    /// came from; nothing about it is secret, and nothing about it grants a
    /// right.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.0
    }
}

impl core::fmt::Display for LedgerId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ledger-{}", self.0)
    }
}

impl core::fmt::Debug for LedgerId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(self, f)
    }
}

/// The next ledger identity, and the only place it moves.
///
/// [`Ordering::Relaxed`] is enough: the counter's one job is to hand a
/// different number to a different pool, and an atomic increment does that
/// without ordering anything else.
static NEXT_LEDGER: AtomicU64 = AtomicU64::new(0);

/// The size of the pool and the weights its credits are counted in.
///
/// [`PoolConfig::default`] is the documented default: 90 credits of `250_000`
/// weighted tokens each, at [`Weights::default`]. One credit is one ordinary
/// agent turn (`SPEC.md` section 6), which is why the default pool affords about
/// ninety turns rather than three.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PoolConfig {
    credits: u64,
    tokens_per_credit: u64,
    weights: Weights,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            credits: 90,
            tokens_per_credit: 250_000,
            weights: Weights::default(),
        }
    }
}

impl PoolConfig {
    /// A pool of `credits` credits, each worth `tokens_per_credit` weighted
    /// tokens, at the default weights.
    ///
    /// Everything a ledger depends on is checked here, once, so that no later
    /// operation has to wonder whether its configuration is coherent: a
    /// dimension of zero is refused, the product must fit in a `u64`, and the
    /// weights must obey the ordering `SPEC.md` section 6 states.
    ///
    /// # Errors
    ///
    /// [`BudgetError::PoolNotPositive`] for a zero dimension and
    /// [`BudgetError::PoolOverflow`] when the product does not fit in a `u64`.
    /// The default weights are validated here and are valid by construction,
    /// so they add no refusal.
    pub fn new(credits: u64, tokens_per_credit: u64) -> Result<Self, BudgetError> {
        if credits == 0 {
            return Err(BudgetError::PoolNotPositive { field: "credits" });
        }
        if tokens_per_credit == 0 {
            return Err(BudgetError::PoolNotPositive {
                field: "tokens_per_credit",
            });
        }
        if credits.checked_mul(tokens_per_credit).is_none() {
            return Err(BudgetError::PoolOverflow {
                credits,
                tokens_per_credit,
            });
        }
        let weights = Weights::default();
        weights.validate()?;
        Ok(Self {
            credits,
            tokens_per_credit,
            weights,
        })
    }

    /// The same pool, counted at different weights.
    ///
    /// Changing the weights changes what a credit buys, not how many credits
    /// there are. The set is validated here for the same reason [`PoolConfig::new`]
    /// validates it: the arithmetic must never meet a weight set that inverts
    /// the specification.
    ///
    /// # Errors
    ///
    /// The weight refusals [`Weights::validate`] reports:
    /// [`BudgetError::WeightNotPositive`] and
    /// [`BudgetError::WeightOutOfOrder`].
    pub fn with_weights(mut self, weights: Weights) -> Result<Self, BudgetError> {
        weights.validate()?;
        self.weights = weights;
        Ok(self)
    }

    /// How many credits the pool holds.
    #[must_use]
    pub const fn credits(&self) -> u64 {
        self.credits
    }

    /// What one credit is worth, in weighted tokens.
    #[must_use]
    pub const fn tokens_per_credit(&self) -> u64 {
        self.tokens_per_credit
    }

    /// The weights this pool counts at.
    #[must_use]
    pub const fn weights(&self) -> Weights {
        self.weights
    }

    /// The whole pool, in weighted tokens.
    ///
    /// Cannot overflow: [`PoolConfig::new`] checked the product.
    #[must_use]
    pub const fn capacity(&self) -> u64 {
        self.credits.saturating_mul(self.tokens_per_credit)
    }
}

/// A live claim on the pool, minted by [`Ledger::reserve`] or
/// [`Ledger::grant`].
///
/// The handle is the right to spend, and it is not [`Clone`]: settling consumes
/// it, so a run cannot settle twice, and no code path can spend without one.
/// Its amount is not stored here, because a grant moves credits out of a parent
/// and a cached amount would go stale; the ledger holds the authoritative
/// figure, and [`Ledger::outstanding`] reports it.
///
/// It carries the [`LedgerId`] of the pool that minted it beside the
/// [`ReservationId`]. The number is only a name inside that pool - two pools
/// both mint `res-0` - so the identity is what every operation checks before it
/// touches a node, and a handle carried to another ledger is refused.
#[derive(PartialEq, Eq, Debug)]
pub struct Reservation {
    /// The pool that minted it.
    ledger: LedgerId,
    id: ReservationId,
    attribution: Attribution,
}

impl Reservation {
    /// The identifier a record or a log line names it by.
    #[must_use]
    pub const fn id(&self) -> ReservationId {
        self.id
    }

    /// Who the reservation belongs to.
    #[must_use]
    pub const fn attribution(&self) -> &Attribution {
        &self.attribution
    }
}

/// What a settlement did, which is what the event log wants to record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Settlement {
    /// Which reservation was settled.
    pub reservation: ReservationId,
    /// Who it belonged to.
    pub attribution: Attribution,
    /// The amount the reservation held when it was settled. This is the figure
    /// `replen-store`'s `BudgetSettled` calls `reserved`.
    pub reserved: u64,
    /// The weighted tokens the usage actually cost. `BudgetSettled`'s `actual`.
    pub actual: u64,
    /// What went back to the parent, or to the pool when there is no parent.
    pub returned: u64,
    /// How far the actual exceeded the reservation. Zero on the normal path.
    ///
    /// A non-zero value here is the ledger telling the caller that the pool is
    /// now in deficit by at least this much; see the module documentation for
    /// why it is recorded rather than refused.
    pub overrun: u64,
}

/// What a refund returned, and to whom.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Refund {
    /// Which reservation was released.
    pub reservation: ReservationId,
    /// Who it belonged to.
    pub attribution: Attribution,
    /// What it held when it was released, which is exactly what went back.
    pub returned: u64,
}

/// The pool as a report sees it.
///
/// [`Snapshot::committed`] is the number the invariant is about: `spent` plus
/// everything still live. It is at most [`Snapshot::capacity`] unless an overrun
/// has happened, and then the excess is exactly [`Snapshot::deficit`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Snapshot {
    /// The whole pool, in weighted tokens.
    pub capacity: u64,
    /// Everything settled, charged in full, overruns included.
    pub spent: u64,
    /// Everything held by live reservations.
    pub reserved: u64,
    /// What a reservation may still take: `capacity - committed`, floored at
    /// zero.
    pub available: u64,
    /// How far `committed` exceeds `capacity`. Zero unless an overrun happened.
    pub deficit: u64,
    /// How many reservations are live.
    pub live: usize,
    /// The configured size of the pool in credits.
    pub credits: u64,
    /// What one credit is worth, in weighted tokens.
    pub tokens_per_credit: u64,
}

impl Snapshot {
    /// `spent + reserved`: everything the pool has promised or paid.
    #[must_use]
    pub const fn committed(&self) -> u64 {
        self.spent.saturating_add(self.reserved)
    }

    /// The whole credits still available, rounded down.
    ///
    /// A floor, not a fraction: credits are a display unit and this crate has no
    /// floats, so a pool with `249_999` weighted tokens left at `250_000` per
    /// credit reports zero credits and `249_999` tokens.
    #[must_use]
    pub fn available_credits(&self) -> u64 {
        self.available
            .checked_div(self.tokens_per_credit)
            .unwrap_or(0)
    }

    /// Whether the pool is in deficit, and therefore lends nothing further.
    #[must_use]
    pub const fn is_in_deficit(&self) -> bool {
        self.deficit > 0
    }
}

/// One live reservation's bookkeeping.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Node {
    /// What the reservation still holds. Reduced by grants, grown by a child's
    /// refund.
    outstanding: u64,
    /// The reservation this one was carved out of, when it was a grant.
    parent: Option<ReservationId>,
}

/// The pool's state, always reached through the mutex.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Pool {
    /// The identity of this pool, carried by every handle it mints.
    id: LedgerId,
    config: PoolConfig,
    /// Settled spend, charged in full, overruns included.
    spent: u64,
    /// The sum of every live node's outstanding amount. Kept as a running total
    /// so that `available` is one subtraction; the tests check it against the
    /// fold it is supposed to equal.
    live: u64,
    next: u64,
    nodes: BTreeMap<ReservationId, Node>,
    charges: BTreeMap<Attribution, Charge>,
    /// The routing the daemon recorded for an attribution, before its run.
    routes: BTreeMap<Attribution, RouteRecord>,
    /// The price records the daemon installed from the resolved catalogue.
    prices: PriceTable,
    /// The totals and the bounded per-turn window.
    report: Aggregates,
    /// Hidden billed calls per session and kind.
    hidden: BTreeMap<(SessionId, HiddenKind), Totals>,
}

impl Pool {
    fn new(config: PoolConfig) -> Self {
        Self {
            id: LedgerId::mint(),
            config,
            spent: 0,
            live: 0,
            next: 0,
            nodes: BTreeMap::new(),
            charges: BTreeMap::new(),
            routes: BTreeMap::new(),
            prices: PriceTable::new(),
            report: Aggregates::default(),
            hidden: BTreeMap::new(),
        }
    }

    const fn capacity(&self) -> u64 {
        self.config.capacity()
    }

    const fn committed(&self) -> u64 {
        self.spent.saturating_add(self.live)
    }

    const fn available(&self) -> u64 {
        self.capacity().saturating_sub(self.committed())
    }

    const fn deficit(&self) -> u64 {
        self.committed().saturating_sub(self.capacity())
    }

    /// The pool as a report sees it.
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            capacity: self.capacity(),
            spent: self.spent,
            reserved: self.live,
            available: self.available(),
            deficit: self.deficit(),
            live: self.nodes.len(),
            credits: self.config.credits(),
            tokens_per_credit: self.config.tokens_per_credit(),
        }
    }

    /// The report over every turn, scoped to one session when asked.
    fn report(&self, session: Option<SessionId>) -> Report {
        let mut report = self.report.report(session, self.snapshot());
        report.hidden = HiddenKind::ALL
            .iter()
            .map(|kind| {
                let totals = session.map_or_else(
                    || {
                        let mut summed = Totals::default();
                        for ((_, bucket), value) in &self.hidden {
                            if bucket == kind {
                                summed.merge(value);
                            }
                        }
                        summed
                    },
                    |wanted| {
                        self.hidden
                            .get(&(wanted, *kind))
                            .copied()
                            .unwrap_or_default()
                    },
                );
                (*kind, totals)
            })
            .collect();
        report.routes = self
            .routes
            .values()
            .filter(|route| session.is_none_or(|wanted| route.attribution.session() == wanted))
            .cloned()
            .collect();
        report
    }

    /// The next identifier, and the only place `next` moves.
    const fn mint(&mut self) -> ReservationId {
        let id = ReservationId(self.next);
        self.next = self.next.saturating_add(1);
        id
    }

    /// The refusal for a handle that names another pool, and `Ok` otherwise.
    ///
    /// Every operation that accepts a [`Reservation`] goes through this check
    /// before it reads or removes a node, and it runs under the lock that already
    /// protects the nodes: a handle whose identity is not this pool's names no
    /// reservation here, however its number compares.
    fn named(&self, reservation: &Reservation) -> Result<(), BudgetError> {
        if reservation.ledger == self.id {
            return Ok(());
        }
        Err(BudgetError::UnknownReservation {
            reservation: reservation.id,
        })
    }

    /// The live node this handle names here, or the refusal.
    fn node(&self, reservation: &Reservation) -> Result<&Node, BudgetError> {
        self.named(reservation)?;
        self.nodes
            .get(&reservation.id)
            .ok_or(BudgetError::UnknownReservation {
                reservation: reservation.id,
            })
    }

    /// Remove the live node this handle names here, or the refusal.
    ///
    /// The identity is checked before the removal, so a handle minted by another
    /// pool cannot take this pool's node out of the map and book a settlement
    /// against it.
    fn take(&mut self, reservation: &Reservation) -> Result<Node, BudgetError> {
        self.named(reservation)?;
        self.nodes
            .remove(&reservation.id)
            .ok_or(BudgetError::UnknownReservation {
                reservation: reservation.id,
            })
    }

    fn charge_mut(&mut self, attribution: &Attribution) -> &mut Charge {
        self.charges.entry(attribution.clone()).or_default()
    }

    /// Give `amount` back to `parent`, or to the pool when the parent is gone.
    ///
    /// "To the pool" is not a write: `available` is derived from `live`, so
    /// simply not adding the amount to any node returns it.
    fn restore(&mut self, parent: Option<ReservationId>, amount: u64) {
        let Some(parent) = parent else {
            return;
        };
        if let Some(node) = self.nodes.get_mut(&parent) {
            node.outstanding = node.outstanding.saturating_add(amount);
            self.live = self.live.saturating_add(amount);
        }
    }
}

/// The global pool: reserve the worst case, settle the measurement, refund the
/// rest.
///
/// See the module documentation for the invariant, the overrun policy and the
/// concurrency claim.
#[derive(Debug)]
pub struct Ledger {
    pool: Mutex<Pool>,
}

impl Ledger {
    /// A ledger over the given pool.
    #[must_use]
    pub fn new(config: PoolConfig) -> Self {
        Self {
            pool: Mutex::new(Pool::new(config)),
        }
    }

    /// A ledger over [`PoolConfig::default`]: 90 credits of `250_000` weighted
    /// tokens.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(PoolConfig::default())
    }

    /// The lock, recovering from a poisoned mutex.
    ///
    /// A panic in one thread must not make the workspace's budget unreadable for
    /// every other thread: a poisoned ledger would turn one bug into a
    /// permanently unusable pool. The recovery is sound here because each
    /// operation applies its mutation as a sequence of field assignments with no
    /// panicking step in between - no indexing, no arithmetic that can trap, no
    /// allocation after the first mutation - so the state a panicking thread
    /// leaves is the state before its last assignment, which is still a
    /// consistent pool.
    fn lock(&self) -> MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The weights this ledger counts at.
    #[must_use]
    pub fn weights(&self) -> Weights {
        self.lock().config.weights()
    }

    /// Hold `amount` weighted tokens for `attribution`, or hold nothing.
    ///
    /// All-or-nothing: the availability check and the reservation happen under
    /// one lock, and a refusal leaves the pool exactly as it was. This is the
    /// operation the scheduler calls before it dispatches, with the worst case
    /// the run could cost.
    ///
    /// # Errors
    ///
    /// [`BudgetError::ZeroReservation`] for a zero amount, and
    /// [`BudgetError::Insufficient`] when the amount exceeds what the pool can
    /// still promise; in both cases the pool is unchanged.
    pub fn reserve(
        &self,
        attribution: Attribution,
        amount: u64,
    ) -> Result<Reservation, BudgetError> {
        if amount == 0 {
            return Err(BudgetError::ZeroReservation);
        }
        let mut pool = self.lock();
        let available = pool.available();
        if amount > available {
            return Err(BudgetError::Insufficient {
                requested: amount,
                available,
            });
        }
        let id = pool.mint();
        pool.live = pool.live.saturating_add(amount);
        pool.nodes.insert(
            id,
            Node {
                outstanding: amount,
                parent: None,
            },
        );
        let charge = pool.charge_mut(&attribution);
        charge.reserved = charge.reserved.saturating_add(amount);
        let ledger = pool.id;
        drop(pool);
        Ok(Reservation {
            ledger,
            id,
            attribution,
        })
    }

    /// Carve a child reservation out of a parent's outstanding amount.
    ///
    /// A transfer, not a loan: the pool's `live` total is unchanged, so a child
    /// grant cannot widen the pool, and the parent's own ceiling is what bounds
    /// the child. The child's completion returns its remainder to the parent,
    /// which is what "unused credits return on completion" means for a subtree.
    ///
    /// # Errors
    ///
    /// [`BudgetError::ZeroReservation`] for a zero amount,
    /// [`BudgetError::UnknownReservation`] when the parent is not live in this
    /// ledger, and [`BudgetError::GrantExceedsParent`] when the amount exceeds
    /// the parent's outstanding ceiling.
    pub fn grant(
        &self,
        parent: &Reservation,
        attribution: Attribution,
        amount: u64,
    ) -> Result<Reservation, BudgetError> {
        if amount == 0 {
            return Err(BudgetError::ZeroReservation);
        }
        let mut pool = self.lock();
        let outstanding = pool.node(parent)?.outstanding;
        if amount > outstanding {
            return Err(BudgetError::GrantExceedsParent {
                parent: parent.id,
                requested: amount,
                outstanding,
            });
        }
        let id = pool.mint();
        if let Some(node) = pool.nodes.get_mut(&parent.id) {
            node.outstanding = outstanding.saturating_sub(amount);
        }
        pool.nodes.insert(
            id,
            Node {
                outstanding: amount,
                parent: Some(parent.id),
            },
        );
        let charge = pool.charge_mut(&attribution);
        charge.reserved = charge.reserved.saturating_add(amount);
        let ledger = pool.id;
        drop(pool);
        Ok(Reservation {
            ledger,
            id,
            attribution,
        })
    }

    /// Charge the measured usage against a reservation and return the rest.
    ///
    /// This is the only method that increases `spent`, and it takes the
    /// reservation by value, so there is no path that spends without one and no
    /// path that settles twice.
    ///
    /// A settlement larger than the reservation is not refused. The whole amount
    /// is charged, [`Settlement::overrun`] names the excess, and the pool's
    /// deficit records it; see the module documentation for why the ledger does
    /// not cap it.
    ///
    /// # Errors
    ///
    /// [`BudgetError::UnknownReservation`] when the reservation is not live in
    /// this ledger; a settlement always succeeds once the reservation is known.
    pub fn settle(
        &self,
        reservation: Reservation,
        usage: Usage,
    ) -> Result<Settlement, BudgetError> {
        self.settle_inner(reservation, usage, None)
    }

    /// Settle a hidden billed call (title, summary or compaction) and record
    /// it in its own breakdown bucket in addition to the session totals.
    ///
    /// # Errors
    ///
    /// [`BudgetError::UnknownReservation`] when the reservation is not live.
    pub fn settle_hidden(
        &self,
        reservation: Reservation,
        usage: Usage,
        kind: HiddenKind,
    ) -> Result<Settlement, BudgetError> {
        self.settle_inner(reservation, usage, Some(kind))
    }

    fn settle_inner(
        &self,
        reservation: Reservation,
        usage: Usage,
        hidden: Option<HiddenKind>,
    ) -> Result<Settlement, BudgetError> {
        let mut pool = self.lock();
        let session = reservation.attribution.session();
        let node = pool.take(&reservation)?;
        let reserved = node.outstanding;
        let actual = pool.config.weights().weighted(usage);
        pool.live = pool.live.saturating_sub(reserved);
        pool.spent = pool.spent.saturating_add(actual);
        let returned = reserved.saturating_sub(actual);
        if returned > 0 {
            pool.restore(node.parent, returned);
        }
        let charge = pool.charge_mut(&reservation.attribution);
        charge.settled = charge.settled.saturating_add(reserved);
        charge.spent = charge.spent.saturating_add(actual);
        let route = pool.routes.get(&reservation.attribution).cloned();
        let price = route
            .as_ref()
            .and_then(|route| pool.prices.get(&route.model).copied());
        let money = usage.reported_cost_micros.map_or_else(
            || price.map(|price| price.of(usage)),
            |micros| Some(Money::from_micros(micros)),
        );
        let price_source = usage.reported_cost_micros.map_or_else(
            || price.map(|price| price.source.to_owned()),
            |_| Some(String::from("endpoint")),
        );
        let index = pool.report.turns_total.saturating_add(1);
        let turn = TurnRecord {
            index,
            session: reservation.attribution.session(),
            agent: reservation.attribution.agent().to_owned(),
            plan: reservation.attribution.plan(),
            item: reservation.attribution.item(),
            model: route.as_ref().map(|route| route.model.clone()),
            provider: route.as_ref().and_then(|route| route.provider.clone()),
            reason: route.as_ref().and_then(|route| route.reason.clone()),
            price_source,
            usage,
            weighted: actual,
            money,
            reserved,
            overrun: actual.saturating_sub(reserved),
        };
        pool.report.record(&turn);
        if let Some(kind) = hidden {
            pool.hidden
                .entry((session, kind))
                .or_default()
                .add(usage, actual, money);
        }
        drop(pool);
        Ok(Settlement {
            reservation: reservation.id,
            attribution: reservation.attribution,
            reserved,
            actual,
            returned,
            overrun: actual.saturating_sub(reserved),
        })
    }

    /// Return everything a reservation still holds, for a run that never spent
    /// it.
    ///
    /// The refund is exactly the outstanding amount, never more: it is read from
    /// the ledger's own record of the reservation, not from anything the caller
    /// supplies, so a caller cannot inflate a refund.
    ///
    /// # Errors
    ///
    /// [`BudgetError::UnknownReservation`] when the reservation is not live in
    /// this ledger.
    pub fn release(&self, reservation: Reservation) -> Result<Refund, BudgetError> {
        let mut pool = self.lock();
        let node = pool.take(&reservation)?;
        let returned = node.outstanding;
        pool.live = pool.live.saturating_sub(returned);
        pool.restore(node.parent, returned);
        let charge = pool.charge_mut(&reservation.attribution);
        charge.settled = charge.settled.saturating_add(returned);
        drop(pool);
        Ok(Refund {
            reservation: reservation.id,
            attribution: reservation.attribution,
            returned,
        })
    }

    /// What a live reservation still holds, when it is still live.
    #[must_use]
    pub fn outstanding(&self, reservation: &Reservation) -> Option<u64> {
        self.lock()
            .node(reservation)
            .ok()
            .map(|node| node.outstanding)
    }

    /// The pool as a report sees it.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.lock().snapshot()
    }

    /// Record the routing decision a run was started under.
    ///
    /// The ledger cannot read a model name from a settlement: the reservation
    /// carries a session and an agent, not a provider. So the caller that made
    /// the decision records it here, once per attribution and run, and every
    /// settlement under that attribution is billed to that model. A second call
    /// replaces the first, which is what a retried run on a fallback model
    /// means; the turns already settled keep the model they were recorded with.
    ///
    /// The reason is the routing decision's own sentence, or `None` when the
    /// caller had none. It is never derived here, because a reason this crate
    /// invented would be a routing explanation the router never gave.
    pub fn route(
        &self,
        attribution: Attribution,
        model: impl Into<String>,
        provider: Option<String>,
        reason: Option<String>,
        fallback: Option<String>,
    ) -> RouteRecord {
        let record = RouteRecord {
            attribution: attribution.clone(),
            model: model.into(),
            provider,
            reason,
            fallback,
        };
        self.lock().routes.insert(attribution, record.clone());
        record
    }

    /// The routing decision recorded for an attribution, when there is one.
    #[must_use]
    pub fn recorded_route(&self, attribution: &Attribution) -> Option<RouteRecord> {
        self.lock().routes.get(attribution).cloned()
    }

    /// Install the price records the daemon resolved from `[routing.models]`.
    ///
    /// A turn is priced at settlement against the table in force then, so the
    /// caller installs it before the run starts. A model absent from the table
    /// is unpriced, and a price change in a config layer is a new table rather
    /// than a constant in this crate.
    pub fn set_prices(&self, prices: PriceTable) {
        self.lock().prices = prices;
    }

    /// The price records in force, for a reader that wants to name them.
    #[must_use]
    pub fn prices(&self) -> PriceTable {
        self.lock().prices.clone()
    }

    /// The whole ledger as a report, every session included.
    #[must_use]
    pub fn report(&self) -> Report {
        let pool = self.lock();
        pool.report(None)
    }

    /// The ledger as a report scoped to one session.
    ///
    /// The pool comes with it: a session's spend is only meaningful beside what
    /// is left of the pool that pays for it. The per-model and per-agent totals
    /// are the session's; the running aggregates are the ledger's, so the client
    /// adds nothing.
    #[must_use]
    pub fn report_for(&self, session: SessionId) -> Report {
        let pool = self.lock();
        pool.report(Some(session))
    }

    /// What one attribution has reserved and spent.
    #[must_use]
    pub fn charge(&self, attribution: &Attribution) -> Option<Charge> {
        self.lock().charges.get(attribution).copied()
    }

    /// Every attribution with a charge, in identifier order.
    #[must_use]
    pub fn charges(&self) -> Vec<(Attribution, Charge)> {
        self.lock()
            .charges
            .iter()
            .map(|(attribution, charge)| (attribution.clone(), *charge))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::{ItemId, PlanId, SessionId};

    use crate::replen_budget::price::Price;

    const SESSION: &str = "sess_0000000000000000000000000a";
    const ITEM: &str = "item_0000000000000000000000000a";
    const PLAN: &str = "plan_0000000000000000000000000a";

    /// One ordinary agent turn, in weighted tokens.
    ///
    /// `SPEC.md` section 6: "A credit is one ordinary agent turn", and the
    /// denomination it states is 1 credit = 250k weighted tokens, one turn at
    /// the default weights. The same number is `replen-agent`'s `ONE_TURN`, which
    /// is what a run reserves before each model call.
    ///
    /// It is written here rather than imported because `replen-agent` depends on
    /// this crate: a `dev-dependency` back on it would be a cycle. So the
    /// denomination is stated once, and [`a_pool_is_denominated_in_turns`]
    /// compares the three things that carry it - this constant, the default
    /// configuration, and the reservation the ledger records for a turn. The
    /// fourth comparison, that `replen-agent::ONE_TURN` is this number, can only be
    /// made in `replen-agent`, which may import both; until it is, the doc comment
    /// is the link, and it is the only one there is.
    const ONE_TURN: u64 = 250_000;

    fn who(agent: &str) -> Result<Attribution, Box<dyn std::error::Error>> {
        Ok(Attribution::new(SessionId::parse(SESSION)?, agent)?)
    }

    /// A usage whose weighted cost is exactly `fresh` at the default weights,
    /// where `fresh` is a multiple of four.
    fn usage_costing(fresh: u64) -> Usage {
        Usage {
            input: fresh,
            ..Usage::default()
        }
    }

    /// The whole default pool, in weighted tokens.
    ///
    /// Every total in this module is this value, or this value minus a spend the
    /// test performed itself. Written as a derivation rather than as `900_000`
    /// because the total is a consequence of two configured numbers, and a test
    /// that restates a consequence cannot tell a wrong configuration from a
    /// wrong expectation: when the denomination moved, twenty hand-written
    /// totals failed together and none of them named the cause.
    fn pool() -> u64 {
        let config = PoolConfig::default();
        config.credits() * config.tokens_per_credit()
    }

    #[test]
    fn the_default_pool_is_ninety_credits_of_one_turn() {
        let config = PoolConfig::default();
        assert_eq!(config.credits(), 90);
        assert_eq!(config.tokens_per_credit(), ONE_TURN);
        assert_eq!(config.capacity(), pool());
        assert_eq!(config.weights(), Weights::default());

        let snapshot = Ledger::with_defaults().snapshot();
        assert_eq!(snapshot.capacity, pool());
        assert_eq!(snapshot.available, pool());
        assert_eq!(snapshot.available_credits(), config.credits());
        assert_eq!(snapshot.committed(), 0);
        assert!(!snapshot.is_in_deficit());
    }

    #[test]
    fn a_pool_is_denominated_in_turns() -> Result<(), Box<dyn std::error::Error>> {
        // The defect this test exists to prevent: the pool was denominated at
        // 10_000 while a turn cost 250_000, so it afforded three turns and
        // called itself ninety credits, and both crates were green.
        let config = PoolConfig::default();

        // The pool affords the turns the schedule promises it affords.
        let afforded = config.capacity();
        let promised = config.credits() * ONE_TURN;
        assert!(
            afforded >= promised,
            "a pool of {} credits at {} weighted tokens each affords {} turns of \
             {ONE_TURN}, but it is denominated to afford {}",
            config.credits(),
            config.tokens_per_credit(),
            afforded / ONE_TURN,
            config.credits()
        );
        // And it is about one, not several: a denomination that overshoots a
        // turn makes a credit mean more than the size weight it stands for.
        assert!(
            afforded <= promised + promised / 10,
            "a credit of {} weighted tokens is more than a tenth above one turn \
             of {ONE_TURN}, so the pool affords {} turns for {} credits",
            config.tokens_per_credit(),
            afforded / ONE_TURN,
            config.credits()
        );

        // One credit is one turn, exactly: this is the reservation `replen-agent`
        // makes before a model call, and a reservation of it must cost the pool
        // exactly one credit rather than a fraction of one.
        assert_eq!(
            config.tokens_per_credit(),
            ONE_TURN,
            "a credit is {} weighted tokens and a turn costs {ONE_TURN}",
            config.tokens_per_credit()
        );
        let ledger = Ledger::with_defaults();
        let turn = ledger.reserve(who("implementer")?, ONE_TURN)?;
        let after = ledger.snapshot();
        assert_eq!(ledger.outstanding(&turn), Some(config.tokens_per_credit()));
        assert_eq!(after.available_credits(), config.credits() - 1);
        assert_eq!(after.available, (config.credits() - 1) * ONE_TURN);
        Ok(())
    }

    #[test]
    fn a_reservation_holds_credits_until_it_settles() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let reservation = ledger.reserve(who("implementer")?, 100_000)?;

        let held = ledger.snapshot();
        assert_eq!(held.reserved, 100_000);
        assert_eq!(held.spent, 0);
        assert_eq!(held.available, pool() - 100_000);
        assert_eq!(held.live, 1);
        assert_eq!(ledger.outstanding(&reservation), Some(100_000));

        ledger.settle(reservation, usage_costing(0))?;
        let settled = ledger.snapshot();
        assert_eq!(settled.reserved, 0);
        assert_eq!(settled.available, pool());
        assert_eq!(settled.live, 0);
        Ok(())
    }

    #[test]
    fn a_reservation_that_does_not_fit_is_refused_and_leaves_the_pool_untouched()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        // Leave exactly this much available, so the boundary is what the test
        // is about rather than an accident of the pool's size.
        let headroom = 100_000;
        let _held = ledger.reserve(who("implementer")?, pool() - headroom)?;

        let refused = ledger.reserve(who("implementer")?, headroom + 1);
        assert_eq!(
            refused.err(),
            Some(BudgetError::Insufficient {
                requested: headroom + 1,
                available: headroom
            })
        );

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.reserved, pool() - headroom);
        assert_eq!(snapshot.available, headroom);
        assert_eq!(snapshot.live, 1);

        // The same call at exactly the availability is admitted: a refusal is
        // about the size, not about the caller.
        let _fits = ledger.reserve(who("implementer")?, headroom)?;
        assert_eq!(ledger.snapshot().available, 0);
        Ok(())
    }

    #[test]
    fn a_reservation_of_nothing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let refused = ledger.reserve(who("implementer")?, 0);
        assert_eq!(refused.err(), Some(BudgetError::ZeroReservation));
        assert_eq!(ledger.snapshot().live, 0);
        Ok(())
    }

    #[test]
    fn settling_returns_the_remainder_to_the_pool() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let reservation = ledger.reserve(who("implementer")?, 100_000)?;
        // 10_000 fresh input tokens at weight 4 is 40_000 weighted tokens.
        let settlement = ledger.settle(reservation, usage_costing(10_000))?;

        assert_eq!(settlement.reserved, 100_000);
        assert_eq!(settlement.actual, 40_000);
        assert_eq!(settlement.returned, 60_000);
        assert_eq!(settlement.overrun, 0);

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.spent, 40_000);
        assert_eq!(snapshot.reserved, 0);
        assert_eq!(snapshot.available, pool() - 40_000);
        assert_eq!(snapshot.committed(), 40_000);
        Ok(())
    }

    #[test]
    fn releasing_a_reservation_restores_it_exactly() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let before = ledger.snapshot();
        let reservation = ledger.reserve(who("implementer")?, 123_456)?;
        let refund = ledger.release(reservation)?;

        assert_eq!(refund.returned, 123_456);
        let after = ledger.snapshot();
        assert_eq!(after.available, before.available);
        assert_eq!(after.reserved, 0);
        assert_eq!(after.spent, 0);
        assert_eq!(after.live, 0);
        Ok(())
    }

    #[test]
    fn a_release_after_a_settlement_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        // Settling consumes the handle, so this can only be reached by forging
        // one; the ledger refuses the identifier rather than double-crediting.
        let ledger = Ledger::with_defaults();
        let reservation = ledger.reserve(who("implementer")?, 10_000)?;
        let forged = Reservation {
            ledger: reservation.ledger,
            id: reservation.id(),
            attribution: reservation.attribution().clone(),
        };
        ledger.settle(reservation, usage_costing(0))?;
        let refused = ledger.release(forged);
        assert_eq!(
            refused.err(),
            Some(BudgetError::UnknownReservation {
                reservation: ReservationId::new(0)
            })
        );
        Ok(())
    }

    #[test]
    fn an_overrun_is_charged_in_full_and_recorded() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let reservation = ledger.reserve(who("implementer")?, 10_000)?;
        // 10_000 fresh input tokens at weight 4 is 40_000: 30_000 past the
        // reservation.
        let settlement = ledger.settle(reservation, usage_costing(10_000))?;

        assert_eq!(settlement.reserved, 10_000);
        assert_eq!(settlement.actual, 40_000);
        assert_eq!(settlement.returned, 0);
        assert_eq!(settlement.overrun, 30_000);

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.spent, 40_000);
        assert_eq!(snapshot.available, pool() - 40_000);
        assert_eq!(snapshot.deficit, 0);

        let charge = ledger.charge(&who("implementer")?).unwrap_or_default();
        assert_eq!(charge.overrun(), 30_000);
        assert_eq!(charge.outstanding(), 0);
        Ok(())
    }

    #[test]
    fn an_overrun_past_the_whole_pool_puts_it_in_deficit_and_stops_lending()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        // Reserve everything, then spend twice the pool: the settlement is
        // `pool()` weighted tokens past the reservation.
        let reservation = ledger.reserve(who("implementer")?, pool())?;
        let settlement = ledger.settle(reservation, usage_costing(pool() / 2))?;
        assert_eq!(settlement.actual, pool() * 2);
        assert_eq!(settlement.overrun, pool());

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.spent, pool() * 2);
        assert_eq!(snapshot.available, 0);
        assert_eq!(snapshot.deficit, pool());
        assert!(snapshot.is_in_deficit());
        assert_eq!(snapshot.committed(), snapshot.capacity + snapshot.deficit);

        // A deficit lends nothing: the overrun cannot be compounded.
        let refused = ledger.reserve(who("implementer")?, 1);
        assert_eq!(
            refused.err(),
            Some(BudgetError::Insufficient {
                requested: 1,
                available: 0
            })
        );
        Ok(())
    }

    #[test]
    fn a_grant_of_nothing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        // A grant is a transfer, and a transfer of zero mints a child with no
        // ceiling at all: settling that child would charge the pool for
        // whatever it measured and call every token of it an overrun, which is
        // a spend that reserved nothing. The refusal comes before the mint.
        let ledger = Ledger::with_defaults();
        let parent = ledger.reserve(who("implementer")?, 100_000)?;

        let refused = ledger.grant(&parent, who("reviewer")?, 0);
        assert_eq!(refused.err(), Some(BudgetError::ZeroReservation));

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.live, 1);
        assert_eq!(snapshot.reserved, 100_000);
        assert_eq!(ledger.outstanding(&parent), Some(100_000));
        Ok(())
    }

    #[test]
    fn a_child_grant_cannot_widen_the_pool() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let parent = ledger.reserve(who("implementer")?, 100_000)?;
        let before = ledger.snapshot();

        let child = ledger.grant(&parent, who("reviewer")?, 40_000)?;
        let after = ledger.snapshot();
        // A transfer: the same live total, the same availability.
        assert_eq!(after.reserved, before.reserved);
        assert_eq!(after.available, before.available);
        assert_eq!(after.live, 2);
        assert_eq!(ledger.outstanding(&parent), Some(60_000));
        assert_eq!(ledger.outstanding(&child), Some(40_000));

        // The parent cannot give more than it has left.
        let refused = ledger.grant(&parent, who("reviewer")?, 60_001);
        assert!(
            matches!(
                refused,
                Err(BudgetError::GrantExceedsParent {
                    outstanding: 60_000,
                    ..
                })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn unused_child_credits_return_to_the_parent_not_the_pool()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let parent = ledger.reserve(who("implementer")?, 100_000)?;
        let child = ledger.grant(&parent, who("reviewer")?, 40_000)?;

        // The child spends 20_000 and returns 20_000 to the parent.
        let settlement = ledger.settle(child, usage_costing(5_000))?;
        assert_eq!(settlement.actual, 20_000);
        assert_eq!(settlement.returned, 20_000);
        assert_eq!(ledger.outstanding(&parent), Some(80_000));

        let mid = ledger.snapshot();
        assert_eq!(mid.reserved, 80_000);
        assert_eq!(mid.spent, 20_000);
        assert_eq!(mid.available, pool() - 100_000);

        // The parent finishes: its remainder goes to the pool.
        let done = ledger.settle(parent, usage_costing(5_000))?;
        assert_eq!(done.reserved, 80_000);
        assert_eq!(done.actual, 20_000);
        assert_eq!(done.returned, 60_000);

        let end = ledger.snapshot();
        assert_eq!(end.spent, 40_000);
        assert_eq!(end.reserved, 0);
        assert_eq!(end.available, pool() - 40_000);
        assert_eq!(end.live, 0);
        Ok(())
    }

    #[test]
    fn a_child_of_a_departed_parent_returns_to_the_pool() -> Result<(), Box<dyn std::error::Error>>
    {
        let ledger = Ledger::with_defaults();
        let parent = ledger.reserve(who("implementer")?, 100_000)?;
        let child = ledger.grant(&parent, who("reviewer")?, 40_000)?;
        ledger.release(parent)?;

        // The parent is gone, so the child's remainder has nowhere to return to
        // but the pool.
        let refund = ledger.release(child)?;
        assert_eq!(refund.returned, 40_000);
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.available, pool());
        assert_eq!(snapshot.live, 0);
        assert_eq!(snapshot.reserved, 0);
        Ok(())
    }

    #[test]
    fn every_settlement_is_attributable() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let plan = PlanId::parse(PLAN)?;
        let item = ItemId::parse(ITEM)?;

        let implementer = who("implementer")?.with_plan(plan).with_item(item);
        let reservation = ledger.reserve(implementer.clone(), 100_000)?;
        ledger.settle(reservation, usage_costing(2_000))?;

        let reviewer = who("reviewer")?;
        let reservation = ledger.reserve(reviewer.clone(), 50_000)?;
        ledger.release(reservation)?;

        let charge = ledger.charge(&implementer).unwrap_or_default();
        assert_eq!(charge.reserved, 100_000);
        assert_eq!(charge.settled, 100_000);
        assert_eq!(charge.spent, 8_000);

        // A release resolves a reservation with no spend.
        let released = ledger.charge(&reviewer).unwrap_or_default();
        assert_eq!(released.reserved, 50_000);
        assert_eq!(released.settled, 50_000);
        assert_eq!(released.spent, 0);
        assert_eq!(released.outstanding(), 0);

        assert_eq!(ledger.charges().len(), 2);
        assert_eq!(ledger.charge(&who("nobody")?), None);
        Ok(())
    }

    /// Two pools that have each minted `res-0`, and the handles naming them.
    ///
    /// A sequence number is local to the pool that minted it, so these two
    /// handles carry the same [`ReservationId`] and belong to different pools.
    /// The number alone cannot tell them apart: only the ledger identity the
    /// handle carries can.
    fn two_pools_with_the_same_number()
    -> Result<(Ledger, Reservation, Ledger, Reservation), Box<dyn std::error::Error>> {
        let first = Ledger::with_defaults();
        let second = Ledger::with_defaults();
        let stray = first.reserve(who("implementer")?, 10_000)?;
        let own = second.reserve(who("reviewer")?, 20_000)?;
        assert_eq!(
            stray.id(),
            own.id(),
            "the two pools do not mint the same sequence number, so this fixture proves nothing"
        );
        Ok((first, stray, second, own))
    }

    #[test]
    fn a_reservation_from_another_ledger_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        // The second pool holds nothing, so this is the empty case: the number
        // names no node there. The case that mattered - the same number naming
        // a live node - is below.
        let first = Ledger::with_defaults();
        let second = Ledger::with_defaults();
        let stray = first.reserve(who("implementer")?, 10_000)?;

        let refused = second.settle(stray, usage_costing(0));
        assert_eq!(
            refused.err(),
            Some(BudgetError::UnknownReservation {
                reservation: ReservationId::new(0)
            })
        );
        // The second pool was not charged for the first pool's reservation.
        assert_eq!(second.snapshot().spent, 0);
        Ok(())
    }

    #[test]
    fn settling_a_reservation_from_another_ledger_does_not_consume_its_node()
    -> Result<(), Box<dyn std::error::Error>> {
        // The defect this test exists to prevent: both pools hold `res-0`, so a
        // settle that looked the number up in the second pool found *its* live
        // node, removed it, booked the first pool's attribution against it and
        // spent the second pool's credits. The older test above never created a
        // node in the second pool, so the lookup found nothing whatever the
        // code did.
        let (first, stray, second, _own) = two_pools_with_the_same_number()?;

        let refused = second.settle(stray, usage_costing(0));
        assert_eq!(
            refused.err(),
            Some(BudgetError::UnknownReservation {
                reservation: ReservationId::new(0)
            })
        );

        // Neither pool moved.
        let after = second.snapshot();
        assert_eq!(after.spent, 0);
        assert_eq!(after.reserved, 20_000);
        assert_eq!(after.live, 1);
        assert_eq!(first.snapshot().reserved, 10_000);
        // And nothing was booked under the stranger's attribution here.
        assert_eq!(second.charge(&who("implementer")?), None);
        Ok(())
    }

    #[test]
    fn releasing_a_reservation_from_another_ledger_does_not_refund_its_node()
    -> Result<(), Box<dyn std::error::Error>> {
        let (first, stray, second, _own) = two_pools_with_the_same_number()?;

        let refused = second.release(stray);
        assert_eq!(
            refused.err(),
            Some(BudgetError::UnknownReservation {
                reservation: ReservationId::new(0)
            })
        );

        let after = second.snapshot();
        assert_eq!(after.reserved, 20_000);
        assert_eq!(after.live, 1);
        assert_eq!(after.available, pool() - 20_000);
        assert_eq!(first.snapshot().reserved, 10_000);
        Ok(())
    }

    #[test]
    fn a_reservation_from_another_ledger_has_no_outstanding_amount()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_first, stray, second, _own) = two_pools_with_the_same_number()?;

        // 20_000 is this pool's own node; the stray handle must not be handed
        // it.
        assert_eq!(second.outstanding(&stray), None);
        Ok(())
    }

    #[test]
    fn a_reservation_from_another_ledger_cannot_grant_from_its_node()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_first, stray, second, _own) = two_pools_with_the_same_number()?;

        let refused = second.grant(&stray, who("reviewer")?, 1_000);
        assert_eq!(
            refused.err(),
            Some(BudgetError::UnknownReservation {
                reservation: ReservationId::new(0)
            })
        );
        let after = second.snapshot();
        assert_eq!(after.reserved, 20_000);
        assert_eq!(after.live, 1);
        Ok(())
    }

    #[test]
    fn credits_remaining_is_a_floor_not_a_fraction() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        // Less than one credit left, and a credit is a whole number.
        let leftover = 5_000;
        let _held = ledger.reserve(who("implementer")?, pool() - leftover)?;
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.available, leftover);
        assert_eq!(snapshot.available_credits(), 0);
        Ok(())
    }

    #[test]
    fn a_pool_dimension_of_zero_is_refused() {
        assert_eq!(
            PoolConfig::new(0, 10_000).err(),
            Some(BudgetError::PoolNotPositive { field: "credits" })
        );
        assert_eq!(
            PoolConfig::new(90, 0).err(),
            Some(BudgetError::PoolNotPositive {
                field: "tokens_per_credit"
            })
        );
    }

    #[test]
    fn a_pool_that_does_not_fit_in_a_u64_is_refused() {
        let refused = PoolConfig::new(u64::MAX, 2);
        assert_eq!(
            refused.err(),
            Some(BudgetError::PoolOverflow {
                credits: u64::MAX,
                tokens_per_credit: 2
            })
        );
    }

    #[test]
    fn a_weight_set_that_inverts_the_ordering_never_reaches_the_pool()
    -> Result<(), Box<dyn std::error::Error>> {
        let refused = PoolConfig::default().with_weights(Weights::new(1, 2, 4, 4));
        assert!(
            matches!(
                refused,
                Err(BudgetError::WeightOutOfOrder {
                    class: "output",
                    ..
                })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn a_smaller_pool_with_a_different_credit_size_counts_the_same_tokens()
    -> Result<(), Box<dyn std::error::Error>> {
        // The credit is a display unit; the arithmetic is in weighted tokens.
        let small = Ledger::new(PoolConfig::new(2, 1_000)?);
        let reservation = small.reserve(who("implementer")?, 1_500)?;
        let settlement = small.settle(reservation, usage_costing(250))?;
        assert_eq!(settlement.actual, 1_000);
        assert_eq!(small.snapshot().available, 1_000);
        assert_eq!(small.snapshot().available_credits(), 1);
        Ok(())
    }

    #[test]
    fn the_live_total_is_the_fold_it_is_supposed_to_equal() -> Result<(), Box<dyn std::error::Error>>
    {
        // `live` is a running total, kept so `available` is one subtraction. A
        // running total is a cache, so a test has to check it against the thing
        // it caches.
        let ledger = Ledger::with_defaults();
        let parent = ledger.reserve(who("implementer")?, 100_000)?;
        let child = ledger.grant(&parent, who("reviewer")?, 40_000)?;
        let second = ledger.reserve(who("coordinator")?, 7_000)?;
        ledger.release(child)?;

        let pool = ledger.lock();
        let fold: u64 = pool.nodes.values().map(|node| node.outstanding).sum();
        assert_eq!(pool.live, fold);
        assert_eq!(fold, 107_000);
        drop(pool);
        ledger.release(second)?;
        ledger.release(parent)?;
        Ok(())
    }

    /// Two models, three agents, one session: the fixture the item asks for.
    ///
    /// Each turn is recorded under the route its attribution was given, and
    /// the usage is the provider's own report. The reservation is deliberately
    /// larger than the charge so the report has a headroom to prove.
    fn two_models_three_agents() -> Result<Ledger, Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let session = SessionId::parse(SESSION)?;
        let turns = [
            ("implementer", "deepseek-v4.1-flash", "synthetic", 100_000),
            ("implementer", "deepseek-v4.1-flash", "synthetic", 90_000),
            ("reviewer", "opus", "refuseless", 400_000),
            ("orchestrator", "deepseek-v4.1-flash", "synthetic", 50_000),
        ];
        for (agent, model, provider, reserved) in turns {
            let who = Attribution::new(session, agent)?;
            ledger.route(
                who.clone(),
                model,
                Some(provider.to_owned()),
                Some(format!("{model} is the first candidate for `{agent}`")),
                None,
            );
            let reservation = ledger.reserve(who, reserved)?;
            ledger.settle(
                reservation,
                Usage {
                    input: 10_000,
                    cache_read: 4_000,
                    output: 1_000,
                    ..Usage::default()
                },
            )?;
        }
        Ok(ledger)
    }

    #[test]
    fn a_report_totals_per_model_agent_and_turn() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = two_models_three_agents()?;
        let session = SessionId::parse(SESSION)?;
        let report = ledger.report_for(session);

        // Four turns at 4*(10_000-4_000) + 1*4_000 + 12*1_000 = 40_000.
        assert_eq!(report.totals.turns, 4);
        assert_eq!(report.totals.weighted, 160_000);
        assert_eq!(report.totals.input, 40_000);
        assert_eq!(report.totals.cache_read, 16_000);
        assert_eq!(report.totals.output, 4_000);
        assert_eq!(report.turns.len(), 4);
        assert_eq!(report.turns_total, 4);
        assert_eq!(report.turns_dropped, 0);

        assert_eq!(report.models.len(), 2);
        let flash = report
            .models
            .iter()
            .find(|(model, _)| model.as_deref() == Some("deepseek-v4.1-flash"))
            .map_or_default(|(_, totals)| *totals);
        assert_eq!(flash.turns, 3);
        assert_eq!(flash.weighted, 120_000);
        let opus = report
            .models
            .iter()
            .find(|(model, _)| model.as_deref() == Some("opus"))
            .map_or_default(|(_, totals)| *totals);
        assert_eq!(opus.turns, 1);
        assert_eq!(opus.weighted, 40_000);

        assert_eq!(report.agents.len(), 3);
        let implementer = report
            .agents
            .iter()
            .find(|(agent, _)| agent == "implementer")
            .map_or_default(|(_, totals)| *totals);
        assert_eq!(implementer.turns, 2);
        assert_eq!(implementer.weighted, 80_000);

        // The pool's headroom is the report's, not the client's subtraction.
        let snapshot = ledger.snapshot();
        assert_eq!(report.snapshot.spent, snapshot.spent);
        assert_eq!(report.snapshot.available, snapshot.available);
        assert_eq!(snapshot.reserved, 0);
        // 160_000 weighted tokens of a 250_000-token credit is a fraction, and
        // a credit is a floor: 89 whole credits and 110_000 tokens remain.
        assert_eq!(snapshot.available_credits(), 89);
        assert_eq!(snapshot.available, pool() - 160_000);
        assert!(snapshot.available > 0);

        // The route and its reason are the ones recorded, per turn.
        assert_eq!(report.routes.len(), 3);
        let first = report.turns.first().ok_or("no turn")?;
        assert_eq!(first.index, 1);
        assert_eq!(first.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(first.provider.as_deref(), Some("synthetic"));
        assert!(
            first
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("deepseek-v4.1-flash")),
            "{:?}",
            first.reason
        );
        Ok(())
    }

    #[test]
    fn a_session_report_holds_only_its_own_turns_and_agents()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = two_models_three_agents()?;
        let other = SessionId::parse("sess_0000000000000000000000000b")?;
        let who = Attribution::new(other, "reviewer")?;
        ledger.route(who.clone(), "sonnet", None, None, None);
        let reservation = ledger.reserve(who, 100_000)?;
        ledger.settle(reservation, usage_costing(1_000))?;

        // The whole ledger sees the fifth turn; the session report does not.
        let all = ledger.report();
        assert_eq!(all.totals.turns, 5);
        assert_eq!(all.sessions.len(), 2);
        let session = ledger.report_for(SessionId::parse(SESSION)?);
        assert_eq!(session.totals.turns, 4);
        assert_eq!(session.turns.len(), 4);
        assert!(
            session
                .models
                .iter()
                .all(|(model, _)| model.as_deref() != Some("sonnet")),
            "{:?}",
            session.models
        );
        assert_eq!(session.routes.len(), 3);
        Ok(())
    }

    #[test]
    fn a_settlement_without_a_recorded_route_says_unknown_and_never_a_model()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let who = who("implementer")?;
        let reservation = ledger.reserve(who, 100_000)?;
        ledger.settle(reservation, usage_costing(1_000))?;
        let report = ledger.report();
        let turn = report.turns.first().ok_or("no turn")?;
        assert_eq!(turn.model, None);
        assert_eq!(turn.reason, None);
        assert_eq!(report.models, vec![(None, report.totals)]);
        Ok(())
    }

    #[test]
    fn a_route_does_not_rewrite_the_turns_it_was_recorded_after()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        let who = who("implementer")?;
        let reservation = ledger.reserve(who.clone(), 100_000)?;
        ledger.settle(reservation, usage_costing(1_000))?;
        ledger.route(
            who.clone(),
            "opus",
            Some("synthetic".to_owned()),
            None,
            None,
        );
        let reservation = ledger.reserve(who, 100_000)?;
        ledger.settle(reservation, usage_costing(1_000))?;

        let report = ledger.report();
        assert_eq!(report.turns.len(), 2);
        assert_eq!(report.turns[0].model, None);
        assert_eq!(report.turns[1].model.as_deref(), Some("opus"));
        // And the model totals are split, not retroactively merged.
        assert_eq!(report.models.len(), 2);
        Ok(())
    }

    #[test]
    fn a_model_that_fell_out_of_the_turn_window_is_still_in_the_agent_tally()
    -> Result<(), Box<dyn std::error::Error>> {
        // The per-turn window is bounded; the agent's model list is an
        // aggregate over every settlement. A model used only on the first turn
        // of a long run must still be named, or the money view would hide a
        // model the pool charged for.
        let ledger = Ledger::with_defaults();
        let who = who("implementer")?;
        for index in 0..=TURN_HISTORY {
            let model = if index == 0 { "old" } else { "flash" };
            ledger.route(who.clone(), model, None, None, None);
            let reservation = ledger.reserve(who.clone(), 100_000)?;
            ledger.settle(reservation, usage_costing(1_000))?;
        }
        let report = ledger.report();
        assert_eq!(report.turns_total, u64::try_from(TURN_HISTORY + 1)?);
        assert_eq!(report.turns.len(), TURN_HISTORY);
        assert_eq!(report.turns_dropped, 1);
        assert!(
            report
                .turns
                .iter()
                .all(|turn| turn.model.as_deref() != Some("old")),
            "the first turn is still in the bounded window"
        );
        let models: Vec<&str> = report
            .agent_models
            .iter()
            .filter(|(agent, _, _)| agent == "implementer")
            .filter_map(|(_, model, _)| model.as_deref())
            .collect();
        assert!(models.contains(&"old"), "{models:?}");
        assert!(models.contains(&"flash"), "{models:?}");
        Ok(())
    }

    #[test]
    fn the_report_is_the_fold_of_the_turns_it_keeps() -> Result<(), Box<dyn std::error::Error>> {
        // The totals are a cache over the settlements the ledger performs, so a
        // test checks them against the turns themselves. This is the property a
        // client would break if it added the rows up itself.
        let ledger = two_models_three_agents()?;
        let report = ledger.report();
        let turns: u64 = report.turns.iter().map(|turn| turn.weighted).sum();
        assert_eq!(report.totals.weighted, turns);
        let mut by_agent: BTreeMap<&str, u64> = BTreeMap::new();
        for turn in &report.turns {
            *by_agent.entry(turn.agent.as_str()).or_default() += turn.weighted;
        }
        for (agent, weighted) in by_agent {
            let total = report
                .agents
                .iter()
                .find(|(name, _)| name == agent)
                .map_or_default(|(_, totals)| totals.weighted);
            assert_eq!(total, weighted, "agent {agent}");
        }
        Ok(())
    }

    /// Two models with a price record, and no record for a third.
    ///
    /// The rates are micros per million tokens: `alpha` is $4/M fresh input and
    /// `beta` is $2/M, so one million fresh tokens bill as $4.00 and $2.00.
    fn price_table() -> PriceTable {
        let mut prices = PriceTable::new();
        prices.insert(
            "alpha".to_owned(),
            Price::new(4_000_000, 1_000_000, 2_000_000, 16_000_000),
        );
        prices.insert(
            "beta".to_owned(),
            Price::new(2_000_000, 500_000, 1_000_000, 8_000_000),
        );
        prices
    }

    /// One settled turn on `model`, at a reservation that fits the pool.
    fn settle_on(
        ledger: &Ledger,
        agent: &str,
        model: &str,
        usage: Usage,
    ) -> Result<TurnRecord, Box<dyn std::error::Error>> {
        let who = who(agent)?;
        ledger.route(who.clone(), model, None, None, None);
        let reservation = ledger.reserve(who, ONE_TURN)?;
        ledger.settle(reservation, usage)?;
        Ok(ledger
            .report()
            .turns
            .last()
            .cloned()
            .ok_or("the settlement left no turn")?)
    }

    #[test]
    fn a_priced_turn_carries_money_and_an_unpriced_one_is_none()
    -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());
        let usage = Usage {
            input: 1_000_000,
            ..Usage::default()
        };

        let alpha = settle_on(&ledger, "a", "alpha", usage)?;
        let gamma = settle_on(&ledger, "b", "gamma", usage)?;

        // $4.00 of fresh input, and a model the table does not name is unknown,
        // never a zero.
        assert_eq!(alpha.money, Some(Money::from_micros(4_000_000)));
        assert_eq!(gamma.money, None);
        Ok(())
    }

    #[test]
    fn one_unpriced_turn_poisons_a_total_that_includes_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());
        let usage = Usage {
            input: 1_000_000,
            ..Usage::default()
        };

        settle_on(&ledger, "a", "alpha", usage)?;
        settle_on(&ledger, "b", "beta", usage)?;
        settle_on(&ledger, "c", "gamma", usage)?;

        let report = ledger.report();
        assert_eq!(report.turns.len(), 3);
        assert_eq!(report.totals.priced_turns, 2);
        assert_eq!(report.totals.unpriced_turns, 1);
        // The two priced turns would sum to $6.00, but the total includes an
        // unpriced turn, so the total is unknown. A partial sum here would be a
        // wrong number that looks right.
        assert_eq!(
            report.totals.money, None,
            "an unpriced turn must poison the total, not be dropped from it"
        );
        Ok(())
    }

    #[test]
    fn a_priced_turn_after_an_unpriced_one_does_not_resurrect_a_total()
    -> Result<(), Box<dyn std::error::Error>> {
        // The same invariant from the other end. Poisoning is tested above; the
        // defect this test exists to prevent is the *resurrection*: a priced
        // turn settling after an unpriced one restarts the sum, so the report
        // would say `Some(...)` with the priced turns added up and the unpriced
        // one silently dropped. Once a turn is unpriced the total stays unknown
        // for the rest of the run.
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());
        let usage = Usage {
            input: 1_000_000,
            ..Usage::default()
        };

        settle_on(&ledger, "a", "alpha", usage)?;
        settle_on(&ledger, "b", "gamma", usage)?;
        settle_on(&ledger, "c", "beta", usage)?;

        let report = ledger.report();
        assert_eq!(report.totals.priced_turns, 2);
        assert_eq!(report.totals.unpriced_turns, 1);
        assert_eq!(
            report.totals.money, None,
            "a priced turn after an unpriced one must not resurrect the total"
        );
        Ok(())
    }

    #[test]
    fn a_total_of_only_priced_turns_is_some() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());
        let usage = Usage {
            input: 1_000_000,
            ..Usage::default()
        };

        settle_on(&ledger, "a", "alpha", usage)?;
        settle_on(&ledger, "b", "beta", usage)?;

        // $4.00 + $2.00, and every contributing turn is priced.
        assert_eq!(
            ledger.report().totals.money,
            Some(Money::from_micros(6_000_000))
        );
        Ok(())
    }

    #[test]
    fn a_cache_read_token_costs_its_own_rate() -> Result<(), Box<dyn std::error::Error>> {
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());

        // A million prompt tokens, all served from a cache, at $1/M rather than
        // the $4/M fresh rate.
        let cached = settle_on(
            &ledger,
            "a",
            "alpha",
            Usage {
                input: 1_000_000,
                cache_read: 1_000_000,
                ..Usage::default()
            },
        )?;
        assert_eq!(cached.money, Some(Money::from_micros(1_000_000)));

        // A cache write is the third rate: $2/M.
        let written = settle_on(
            &ledger,
            "b",
            "alpha",
            Usage {
                input: 1_000_000,
                cache_write: 1_000_000,
                ..Usage::default()
            },
        )?;
        assert_eq!(written.money, Some(Money::from_micros(2_000_000)));
        Ok(())
    }

    #[test]
    fn a_priced_turn_of_zero_tokens_is_zero_not_unknown() -> Result<(), Box<dyn std::error::Error>>
    {
        let ledger = Ledger::with_defaults();
        ledger.set_prices(price_table());
        let turn = settle_on(&ledger, "a", "alpha", Usage::default())?;

        // Zero tokens against a known price is the bill that says the work was
        // free, which is `Some(0)` and not the `None` an unpriced model gives.
        assert_eq!(turn.money, Some(Money::ZERO));
        assert_eq!(ledger.report().totals.money, Some(Money::ZERO));
        Ok(())
    }
}
