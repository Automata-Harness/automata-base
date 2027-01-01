//! The budget projection: what was set aside and what was actually spent.
//!
//! Budget arithmetic is rung 2 of the determinism boundary: an algorithm, never
//! a model. The projection is where the arithmetic is recorded, and it has two
//! levels because the two questions are different ones: a session asks "how
//! much of my allowance is still outstanding", and a run asks "how much of what
//! I reserved did I use".
//!
//! Two rules are deliberate:
//!
//! - **An overrun is recorded, not refused.** A run that spends more than it
//!   reserved is a fact; refusing it would leave the spend unrecorded, which is
//!   the one outcome an audit cannot tolerate.
//! - **Arithmetic saturates rather than wrapping.** A `u64` of weighted tokens
//!   does not overflow in practice, and if it ever did, a saturated total is a
//!   wrong number that a reader can see, where a wrapped one is a small number
//!   that looks right.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::replen_core::{RunId, SessionId};
use crate::replen_events::{Event, Payload};

use crate::replen_store::error::ProjectionError;
use crate::replen_store::fingerprint::Canonical;

/// What a session has reserved and settled.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct BudgetSummary {
    /// Everything reserved for the session, ever.
    pub reserved: u64,
    /// The part of that reservation that has been settled.
    pub settled_reserved: u64,
    /// What was actually spent against the settled reservations.
    pub settled_actual: u64,
}

impl BudgetSummary {
    /// What is still reserved and not yet settled.
    ///
    /// A settled reservation that overspent does not make this negative: the
    /// overrun shows up in [`BudgetSummary::overrun`] instead.
    #[must_use]
    pub const fn outstanding(&self) -> u64 {
        self.reserved.saturating_sub(self.settled_reserved)
    }

    /// How much was spent beyond what was reserved and settled.
    #[must_use]
    pub const fn overrun(&self) -> u64 {
        self.settled_actual.saturating_sub(self.settled_reserved)
    }
}

/// What one run reserved and settled.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct RunBudget {
    /// Everything reserved for the run.
    pub reserved: u64,
    /// The part of that reservation that has been settled.
    pub settled: u64,
}

impl RunBudget {
    /// What is still reserved and not yet settled.
    #[must_use]
    pub const fn outstanding(&self) -> u64 {
        self.reserved.saturating_sub(self.settled)
    }
}

/// Every reservation and settlement the log names.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct BudgetProjection {
    sessions: BTreeMap<SessionId, BudgetSummary>,
    runs: BTreeMap<RunId, RunBudget>,
}

impl BudgetProjection {
    /// The totals for one session, when it has a budget at all.
    #[must_use]
    pub fn session(&self, session: SessionId) -> Option<&BudgetSummary> {
        self.sessions.get(&session)
    }

    /// The totals for one run, when it has a budget at all.
    #[must_use]
    pub fn run(&self, run: RunId) -> Option<&RunBudget> {
        self.runs.get(&run)
    }

    /// How many sessions carry a budget.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether no session carries a budget.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Every session with a budget, in identifier order.
    pub fn iter(&self) -> impl Iterator<Item = (&SessionId, &BudgetSummary)> {
        self.sessions.iter()
    }

    /// Fold one event in.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::UnknownSession`] when a settlement names a
    /// session that never reserved a budget.
    pub fn apply(&mut self, event: &Event) -> Result<(), ProjectionError> {
        match &event.payload {
            Payload::BudgetReserved {
                session,
                run,
                amount,
            } => {
                // A reservation is the first budget fact for a session, so it
                // opens the session's totals. Whether the session exists in the
                // log at all is the session projection's question, not this
                // one's.
                let totals = self.sessions.entry(*session).or_default();
                totals.reserved = totals.reserved.saturating_add(*amount);
                let run_totals = self.runs.entry(*run).or_default();
                run_totals.reserved = run_totals.reserved.saturating_add(*amount);
            }
            Payload::BudgetSettled {
                session,
                run,
                reserved,
                actual,
            } => {
                let totals =
                    self.sessions
                        .get_mut(session)
                        .ok_or(ProjectionError::UnknownSession {
                            seq: event.seq,
                            session: *session,
                        })?;
                totals.settled_reserved = totals.settled_reserved.saturating_add(*reserved);
                totals.settled_actual = totals.settled_actual.saturating_add(*actual);
                let run_totals = self.runs.entry(*run).or_default();
                run_totals.settled = run_totals.settled.saturating_add(*reserved);
            }
            _ => {}
        }
        Ok(())
    }
}

impl Canonical for BudgetProjection {
    fn write_canonical(&self, out: &mut String) {
        out.push_str("budget\n");
        for (session, totals) in &self.sessions {
            let _ = writeln!(
                out,
                "  session {session} reserved={} settled_reserved={} settled_actual={}",
                totals.reserved, totals.settled_reserved, totals.settled_actual
            );
        }
        for (run, totals) in &self.runs {
            let _ = writeln!(
                out,
                "  run {run} reserved={} settled={}",
                totals.reserved, totals.settled
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_store::projection::tests::{event_at, run, session};

    #[test]
    fn a_reservation_and_a_settlement_add_up() -> Result<(), ProjectionError> {
        let mut projection = BudgetProjection::default();
        projection.apply(&event_at(
            1,
            Payload::BudgetReserved {
                session: session(0),
                run: run(0),
                amount: 1_000,
            },
        ))?;
        let totals = projection.session(session(0)).copied().unwrap_or_default();
        assert_eq!(totals.reserved, 1_000);
        assert_eq!(totals.outstanding(), 1_000);

        projection.apply(&event_at(
            2,
            Payload::BudgetSettled {
                session: session(0),
                run: run(0),
                reserved: 1_000,
                actual: 640,
            },
        ))?;
        let totals = projection.session(session(0)).copied().unwrap_or_default();
        assert_eq!(totals.outstanding(), 0);
        assert_eq!(totals.settled_actual, 640);
        assert_eq!(totals.overrun(), 0);
        Ok(())
    }

    #[test]
    fn an_overrun_is_recorded_rather_than_refused() -> Result<(), ProjectionError> {
        let mut projection = BudgetProjection::default();
        projection.apply(&event_at(
            1,
            Payload::BudgetReserved {
                session: session(0),
                run: run(0),
                amount: 100,
            },
        ))?;
        projection.apply(&event_at(
            2,
            Payload::BudgetSettled {
                session: session(0),
                run: run(0),
                reserved: 100,
                actual: 130,
            },
        ))?;
        let totals = projection.session(session(0)).copied().unwrap_or_default();
        assert_eq!(totals.overrun(), 30);
        assert_eq!(totals.outstanding(), 0);
        Ok(())
    }

    #[test]
    fn settling_an_unreserved_session_is_refused() {
        let mut projection = BudgetProjection::default();
        let refused = projection.apply(&event_at(
            1,
            Payload::BudgetSettled {
                session: session(3),
                run: run(0),
                reserved: 1,
                actual: 1,
            },
        ));
        assert!(
            matches!(refused, Err(ProjectionError::UnknownSession { .. })),
            "unexpected: {refused:?}"
        );
        assert!(projection.is_empty());
    }

    #[test]
    fn a_run_total_is_kept_alongside_the_session_total() -> Result<(), ProjectionError> {
        let mut projection = BudgetProjection::default();
        projection.apply(&event_at(
            1,
            Payload::BudgetReserved {
                session: session(0),
                run: run(0),
                amount: 40,
            },
        ))?;
        projection.apply(&event_at(
            2,
            Payload::BudgetReserved {
                session: session(0),
                run: run(1),
                amount: 60,
            },
        ))?;
        let session_totals = projection.session(session(0)).copied().unwrap_or_default();
        assert_eq!(session_totals.reserved, 100);
        let first = projection.run(run(0)).copied().unwrap_or_default();
        assert_eq!(first.reserved, 40);
        assert_eq!(first.outstanding(), 40);
        Ok(())
    }

    #[test]
    fn the_rendering_is_ordered_by_key_not_by_arrival() {
        // The property the determinism claim rests on: two projections that saw
        // the same facts in a different order render to the same bytes, because
        // the maps are ordered. A `HashMap` here would make the fingerprint
        // differ between runs.
        let mut one = BudgetProjection::default();
        let mut other = BudgetProjection::default();
        let reserve = |session_index: usize| {
            event_at(
                1,
                Payload::BudgetReserved {
                    session: session(session_index),
                    run: run(session_index),
                    amount: 10,
                },
            )
        };
        let first = reserve(0);
        let second = reserve(1);
        let one_applied = one.apply(&first).and_then(|()| one.apply(&second));
        let other_applied = other.apply(&second).and_then(|()| other.apply(&first));
        assert!(one_applied.is_ok() && other_applied.is_ok());
        assert_eq!(one.canonical_text(), other.canonical_text());
        assert_eq!(one, other);
    }
}
