//! Projections: the state a log implies, and nothing else.
//!
//! A projection is a fold over the log. It holds no independent truth: delete
//! it and replaying the log rebuilds it byte for byte. That is the whole
//! reason the harness is event-sourced, and it is the reason every map in this
//! module is a [`BTreeMap`] or a `Vec` in log
//! order. An unordered map would make two replays of the same log render
//! differently, and the determinism claim would be false in a way that only
//! shows up as a flaky test.
//!
//! Five projections, each answering one question:
//!
//! | Projection | Question |
//! |---|---|
//! | [`SessionProjection`] | which sessions exist and what they have done |
//! | [`RunProjection`] | what one agent run cost and how it ended |
//! | [`PlanProjection`] | what the plan contains and what state each item is in |
//! | [`BudgetProjection`] | what was reserved and what was spent |
//! | [`AuditProjection`] | everything that happened, in order |
//!
//! [`Projections`] is all five, folded by one pass over the log, plus the count
//! of kinds this build did not understand. That count is not decoration: a log
//! written by a newer build is a log with rows in it that this build cannot
//! interpret, and a caller that reports "replayed 40 events" without saying
//! "three of them were unknown" is reporting a state that is quietly incomplete.

pub mod audit;
pub mod budget;
pub mod plan;
pub mod run;
pub mod session;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::replen_events::{Event, Payload, Seq};

pub use audit::{AuditEntry, AuditProjection};
pub use budget::{BudgetProjection, BudgetSummary, RunBudget};
pub use plan::{PlanNodeSummary, PlanProjection, PlanSummary};
pub use run::{RunProjection, RunSummary};
pub use session::{SessionProjection, SessionSummary};

use crate::replen_store::error::ProjectionError;
use crate::replen_store::fingerprint::{Canonical, Fingerprint, quote};

/// The state a log implies.
///
/// Fold it forward with [`Projections::apply`] as events arrive, or rebuild it
/// from zero with [`Projections::rebuild`]. The two produce the same value for
/// the same log; a test holds that, because a projection that only agrees with
/// a fresh rebuild by accident is a projection that will one day disagree.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Projections {
    /// Which sessions exist.
    pub sessions: SessionProjection,
    /// What each run cost.
    pub runs: RunProjection,
    /// What the plan contains.
    pub plan: PlanProjection,
    /// What was reserved and spent.
    pub budget: BudgetProjection,
    /// Everything, in order.
    pub audit: AuditProjection,
    /// How many events of each kind this build did not understand.
    unknown: BTreeMap<String, u64>,
    /// The position of the last event applied.
    last_seq: Option<Seq>,
}

impl Projections {
    /// Rebuild from zero over a log.
    ///
    /// This is the only way the harness produces state at startup, and it is
    /// the path replay takes. It reads nothing but the slice it is given: no
    /// clock, no randomness, no socket, no model. A projection that needed any
    /// of those could not be rebuilt from a log, which is the definition of the
    /// log not being the source of truth.
    ///
    /// # Errors
    ///
    /// Returns the first refusal of [`Projections::apply`]: a
    /// [`ProjectionError::NonMonotonic`] event, or the sub-projection refusal
    /// described there.
    pub fn rebuild(events: &[Event]) -> Result<Self, ProjectionError> {
        let mut projections = Self::default();
        for event in events {
            projections.apply(event)?;
        }
        Ok(projections)
    }

    /// Fold one event in.
    ///
    /// The order is checked here and nowhere else: an event that is not newer
    /// than the last one applied is a log that went backwards, and a fold over
    /// such a log is a state nobody recorded.
    ///
    /// A refusal leaves the state partly folded, because the sub-projections
    /// are folded in turn and one of them may have accepted the event before
    /// another refused it. That is deliberate: the caller's answer to a refused
    /// event is to discard the projections and [`Projections::rebuild`] from the
    /// log, not to keep folding. [`Store::replay`](crate::replen_store::Store::replay) does
    /// exactly that, so nothing in the harness ever continues past a refusal.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::NonMonotonic`] when `event` is not newer than
    /// the last one applied, and the refusal of whichever sub-projection
    /// validates it: [`ProjectionError::DuplicateSession`] or
    /// [`ProjectionError::UnknownSession`] from the session projection,
    /// [`ProjectionError::UnknownSession`] from the budget projection,
    /// [`ProjectionError::UnknownRun`] from the run projection,
    /// [`ProjectionError::DuplicateNode`], [`ProjectionError::UnknownPlan`],
    /// [`ProjectionError::UnknownNode`] or [`ProjectionError::StaleTransition`]
    /// from the plan projection.
    pub fn apply(&mut self, event: &Event) -> Result<(), ProjectionError> {
        if let Some(last) = self.last_seq
            && event.seq <= last
        {
            return Err(ProjectionError::NonMonotonic {
                seq: event.seq,
                last,
            });
        }
        self.sessions.apply(event)?;
        self.runs.apply(event)?;
        self.plan.apply(event)?;
        self.budget.apply(event)?;
        self.audit.apply(event);
        if let Payload::Unknown { kind, .. } = &event.payload {
            let counter = self.unknown.entry(kind.clone()).or_insert(0);
            *counter = counter.saturating_add(1);
        }
        self.last_seq = Some(event.seq);
        Ok(())
    }

    /// The position of the last event applied, when any was.
    #[must_use]
    pub const fn head(&self) -> Option<Seq> {
        self.last_seq
    }

    /// How many events of each unknown kind the log holds.
    ///
    /// Empty means this build understood every row. Anything else is a log
    /// written by a newer build, and the state below is missing whatever those
    /// rows meant.
    #[must_use]
    pub const fn unknown_kinds(&self) -> &BTreeMap<String, u64> {
        &self.unknown
    }

    /// A fingerprint of the canonical rendering.
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.canonical_text())
    }

    /// The canonical rendering of the whole state.
    ///
    /// Inherent rather than trait-only so a caller can compare two states
    /// without importing [`Canonical`] first; the trait is still what makes the
    /// rendering well defined.
    #[must_use]
    pub fn canonical_text(&self) -> String {
        <Self as Canonical>::canonical_text(self)
    }
}

impl Canonical for Projections {
    fn write_canonical(&self, out: &mut String) {
        let _ = writeln!(
            out,
            "head={}",
            self.last_seq
                .map_or_else(|| String::from("-"), |seq| seq.to_string())
        );
        self.sessions.write_canonical(out);
        self.runs.write_canonical(out);
        self.plan.write_canonical(out);
        self.budget.write_canonical(out);
        self.audit.write_canonical(out);
        out.push_str("unknown\n");
        for (kind, count) in &self.unknown {
            let _ = writeln!(out, "  {} {count}", quote(kind));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::replen_core::{NodeId, PlanId, RunId, SessionId};
    use crate::replen_events::{Actor, Correlation, EventDraft, Timestamp};

    /// A fixed timestamp, so a test log is identical on every machine.
    pub fn ts(n: i64) -> Timestamp {
        Timestamp::from_millis(1_700_000_000_000 + n)
    }

    /// A fixed position.
    pub fn seq(n: u64) -> Seq {
        Seq::new(n).unwrap_or_else(|error| panic!("{n} should be a position: {error}"))
    }

    /// A fixed session identifier. The body is 26 Crockford base32 characters.
    pub fn session(n: usize) -> SessionId {
        SessionId::parse(&format!("sess_{}", body(n)))
            .unwrap_or_else(|error| panic!("session {n} should parse: {error}"))
    }

    /// A fixed run identifier.
    pub fn run(n: usize) -> RunId {
        RunId::parse(&format!("run_{}", body(n)))
            .unwrap_or_else(|error| panic!("run {n} should parse: {error}"))
    }

    /// A fixed plan identifier.
    pub fn plan(n: usize) -> PlanId {
        PlanId::parse(&format!("plan_{}", body(n)))
            .unwrap_or_else(|error| panic!("plan {n} should parse: {error}"))
    }

    /// A fixed plan item identifier.
    pub fn node(n: usize) -> NodeId {
        NodeId::parse(&format!("node_{}", body(n)))
            .unwrap_or_else(|error| panic!("node {n} should parse: {error}"))
    }

    /// A 26-character Crockford base32 body, right aligned.
    fn body(n: usize) -> String {
        const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
        let mut text = String::from("0000000000000000000000000");
        text.push(char::from(ALPHABET[n % ALPHABET.len()]));
        text
    }

    /// An event at a fixed position, with no correlation and no cause.
    pub fn event_at(n: u64, payload: Payload) -> Event {
        event_linked(n, payload, None, None)
    }

    /// An event at a fixed position, with a correlation and a cause.
    pub fn event_linked(
        n: u64,
        payload: Payload,
        correlation: Option<&str>,
        causation: Option<u64>,
    ) -> Event {
        let mut draft = EventDraft::new(ts(i64::try_from(n).unwrap_or(0)), Actor::User, payload);
        if let Some(correlation) = correlation {
            draft = draft.correlated(Correlation::new(correlation));
        }
        if let Some(causation) = causation {
            draft = draft.caused_by(seq(causation));
        }
        draft.at(seq(n))
    }

    #[test]
    fn an_empty_log_projects_to_an_empty_state() -> Result<(), ProjectionError> {
        let projections = Projections::rebuild(&[])?;
        assert_eq!(projections.head(), None);
        assert!(projections.sessions.is_empty());
        assert!(projections.runs.is_empty());
        assert!(projections.plan.is_empty());
        assert!(projections.budget.is_empty());
        assert!(projections.audit.is_empty());
        assert!(projections.unknown_kinds().is_empty());
        Ok(())
    }

    #[test]
    fn a_log_that_goes_backwards_is_refused() -> Result<(), ProjectionError> {
        let mut projections = Projections::default();
        projections.apply(&event_at(
            2,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("t"),
            },
        ))?;
        let refused = projections.apply(&event_at(
            1,
            Payload::SessionResumed {
                session: session(0),
            },
        ));
        assert!(
            matches!(
                refused,
                Err(ProjectionError::NonMonotonic { seq: _, last: _ })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_kind_is_counted_rather_than_dropped() -> Result<(), ProjectionError> {
        let projections = Projections::rebuild(&[
            event_at(
                1,
                Payload::SessionCreated {
                    session: session(0),
                    title: String::from("t"),
                },
            ),
            event_at(
                2,
                Payload::Unknown {
                    kind: String::from("addon.custom"),
                    body: String::from("{\"note\":\"kept\"}"),
                },
            ),
            event_at(
                3,
                Payload::Unknown {
                    kind: String::from("addon.custom"),
                    body: String::from("{}"),
                },
            ),
        ])?;
        assert_eq!(projections.unknown_kinds().len(), 1);
        assert_eq!(
            projections.unknown_kinds().get("addon.custom").copied(),
            Some(2)
        );
        // It is still audited: an unknown row is a row that happened.
        assert_eq!(projections.audit.len(), 3);
        assert_eq!(projections.head(), Some(seq(3)));
        Ok(())
    }

    #[test]
    fn folding_forward_agrees_with_rebuilding_from_zero() -> Result<(), ProjectionError> {
        let log = vec![
            event_at(
                1,
                Payload::SessionCreated {
                    session: session(0),
                    title: String::from("t"),
                },
            ),
            event_at(
                2,
                Payload::PromptSubmitted {
                    session: session(0),
                    run: run(0),
                    text: String::from("x"),
                },
            ),
            event_at(
                3,
                Payload::BudgetReserved {
                    session: session(0),
                    run: run(0),
                    amount: 10,
                },
            ),
        ];
        let folded = Projections::rebuild(&log)?;
        let mut incremental = Projections::default();
        for event in &log {
            incremental.apply(event)?;
        }
        assert_eq!(folded, incremental);
        assert_eq!(folded.fingerprint(), incremental.fingerprint());
        Ok(())
    }
}
