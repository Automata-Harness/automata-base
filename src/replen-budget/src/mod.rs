//! Work credits: reserve, settle, refund.
//!
//! This crate is the admission decision that `replen-store`'s budget projection
//! records. The projection answers "what was set aside and what was spent"; this
//! crate answers "may this run start at all, and with how much", and it is the
//! answer the scheduler depends on: a pool that overspends under concurrency
//! makes every later scheduling decision a fiction.
//!
//! `SPEC.md` section 4 puts budget arithmetic on rung 2 of the determinism
//! boundary - an algorithm, never a model - and section 6 states the unit:
//! weighted tokens, "cached input weighs less, output weighs more, reasoning
//! tokens are output".
//!
//! # The four rules
//!
//! 1. **A reservation is a ceiling, not a debit.** [`Ledger::reserve`] holds the
//!    worst case before anything is dispatched; [`Ledger::settle`] charges what
//!    was measured and returns the rest; [`Ledger::release`] returns everything.
//! 2. **A reservation is all-or-nothing.** A refusal leaves the pool exactly as
//!    it was, so a scheduler that retries with a smaller amount is not paying for
//!    its first attempt.
//! 3. **Integer arithmetic only.** A weight is a `u64`, a weighted token is a
//!    `u64`, and there is no float anywhere in the crate - not in the
//!    arithmetic, not in the tests. Credits are a display unit derived by integer
//!    division, so a credit is a floor and never a fraction.
//! 4. **An overrun is recorded, not capped and not refused.** The spend
//!    happened. Charging it in full and reporting the deficit is the only
//!    outcome an audit can use; see [`Ledger::settle`] and the module
//!    documentation of [`ledger`].
//!
//! # The module map
//!
//! | Module | Answers |
//! |---|---|
//! | [`weights`] | what a token of each class weighs, and the weighted total |
//! | [`attribution`] | who reserved, and what each attribution reserved and spent |
//! | [`ledger`] | the pool: reserve, grant, settle, release, report |
//! | [`price`] | what a turn costs in money, when its model carries a price |
//! | [`error`] | the typed refusals and their stable codes |
//!
//! # The invariant, and how it is proven
//!
//! `committed = spent + live reservations` never exceeds the pool's capacity,
//! except through an overrun, whose excess is exactly the reported deficit. The
//! ledger keeps that true by construction - the availability check and the
//! reservation are one critical section - and `tests/concurrency.rs` tries to
//! break it with sixteen threads on a barrier: sixteen reservations for the same
//! credits, all released at once, of which exactly as many as fit are admitted
//! and the rest are refused. It is a test about threads, not about an
//! interleaving, because "concurrent" means threads; a single-threaded test of
//! the same property would be a claim about nothing.
//!
//! # What is not here
//!
//! The projection is not reimplemented: `replen-store` owns the totals the event
//! log yields, and this crate does not depend on it. A [`Settlement`] carries the
//! two numbers that projection's `BudgetSettled` payload wants - `reserved` and
//! `actual` - so recording one is a field-for-field copy, and the two cannot
//! disagree about the arithmetic.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_budget::{Attribution, Ledger, Usage};
//! use replen_base::replen_core::SessionId;
//!
//! let ledger = Ledger::with_defaults();
//! let whole_pool = ledger.snapshot().capacity;
//! let session = SessionId::parse("sess_0000000000000000000000000a")?;
//! let who = Attribution::new(session, "implementer")?;
//!
//! // The worst case, reserved before anything is dispatched.
//! let reservation = ledger.reserve(who, 100_000)?;
//!
//! // What the provider measured: 6k fresh input at weight 4, 1k output at 12.
//! let usage = Usage {
//!     input: 6_000,
//!     output: 1_000,
//!     ..Usage::default()
//! };
//! let settlement = ledger.settle(reservation, usage)?;
//! assert_eq!(settlement.actual, 24_000 + 12_000);
//! assert_eq!(settlement.returned, 100_000 - 36_000);
//!
//! // The remainder went back to the pool, not into a second allowance.
//! assert_eq!(ledger.snapshot().available, whole_pool - 36_000);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod attribution;
pub mod error;
pub mod ledger;
pub mod price;
pub mod weights;

pub use attribution::{Attribution, Charge};
pub use error::BudgetError;
pub use ledger::{
    HiddenKind, Ledger, LedgerId, PoolConfig, Refund, Report, Reservation, ReservationId,
    RouteRecord, Settlement, Snapshot, TURN_HISTORY, Totals, TurnRecord,
};
pub use price::{Money, Price, PriceTable};
pub use weights::{Usage, Weights};
