//! Who a reservation belongs to, and what it did with the credits.
//!
//! The review checklist for this item ends with "every spend is attributable",
//! and the way that is made true rather than promised is structural: a
//! reservation cannot exist without an [`Attribution`], and the only path that
//! charges the pool takes a reservation by value. There is no method that
//! spends on behalf of nobody.
//!
//! The four axes are the four questions a report asks about a bill: which
//! session, which agent, which plan, which item. A session and an agent are
//! required, because a run always has both; a plan and an item are optional,
//! because a great deal of work - a question answered, a probe of the provider -
//! belongs to a session and not to an item of the board. Attributing that work
//! to a fabricated item would be worse than attributing it to the session
//! alone.
//!
//! [`Charge`] is the per-attribution ledger, and its field names are
//! deliberately the same as `replen-store`'s `BudgetSummary`: `reserved`,
//! `settled`, `spent`, and the two questions [`Charge::outstanding`] and
//! [`Charge::overrun`]. A reader who has understood one has understood the
//! other, and a disagreement between them is visible as a difference in
//! spelling rather than hidden behind one.

use crate::replen_core::{ItemId, PlanId, SessionId};

use crate::replen_budget::error::BudgetError;

/// The session, agent, plan and item a reservation is made for.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attribution {
    session: SessionId,
    agent: String,
    #[serde(default)]
    plan: Option<PlanId>,
    #[serde(default)]
    item: Option<ItemId>,
}

impl Attribution {
    /// Attribute a reservation to a session and an agent.
    ///
    /// Both are required. An agent name that is empty or only whitespace is
    /// refused rather than stored: it would make the spend unattributable while
    /// looking attributable, which is the failure mode the checklist names.
    ///
    /// # Errors
    ///
    /// [`BudgetError::AttributionIncomplete`] when `agent` is empty or only
    /// whitespace.
    pub fn new(session: SessionId, agent: impl Into<String>) -> Result<Self, BudgetError> {
        let agent = agent.into();
        if agent.trim().is_empty() {
            return Err(BudgetError::AttributionIncomplete { field: "agent" });
        }
        Ok(Self {
            session,
            agent,
            plan: None,
            item: None,
        })
    }

    /// Attribute to a plan as well.
    #[must_use]
    pub const fn with_plan(mut self, plan: PlanId) -> Self {
        self.plan = Some(plan);
        self
    }

    /// Attribute to a board item as well.
    #[must_use]
    pub const fn with_item(mut self, item: ItemId) -> Self {
        self.item = Some(item);
        self
    }

    /// The session the reservation belongs to.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// The agent the reservation belongs to.
    #[must_use]
    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// The plan, when the work belongs to one.
    #[must_use]
    pub const fn plan(&self) -> Option<PlanId> {
        self.plan
    }

    /// The item, when the work belongs to one.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        self.item
    }
}

/// What one attribution has reserved and settled.
///
/// The names are `replen-store`'s, on purpose. The difference between the two is
/// one of scope: a charge is per attribution, and the ledger's
/// [`Snapshot`](crate::replen_budget::Snapshot) is the authority on the pool as a whole.
///
/// A parent's charge is a *ceiling* view, not a debit view. A reservation of
/// `100_000` that grants `40_000` to a child still shows `100_000` reserved
/// under the parent, and the child's spend is counted under the child. A
/// subtree's spend
/// is therefore the sum over the subtree, and the pool's `spent` is the only
/// number that is already a total.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Charge {
    /// Everything reserved under this attribution, ever, grants included.
    pub reserved: u64,
    /// The part of that reservation that has been settled or released.
    pub settled: u64,
    /// What reservations under this attribution actually spent.
    pub spent: u64,
}

impl Charge {
    /// What is still reserved under this attribution and not yet resolved.
    ///
    /// A settled reservation that overspent does not make this negative: the
    /// overrun shows up in [`Charge::overrun`] instead, which is the same rule
    /// `replen-store`'s `BudgetSummary` follows.
    #[must_use]
    pub const fn outstanding(&self) -> u64 {
        self.reserved.saturating_sub(self.settled)
    }

    /// How much was spent beyond what was reserved and settled.
    #[must_use]
    pub const fn overrun(&self) -> u64 {
        self.spent.saturating_sub(self.settled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Result<SessionId, crate::replen_core::IdError> {
        SessionId::parse("sess_0000000000000000000000000a")
    }

    fn plan() -> Result<PlanId, crate::replen_core::IdError> {
        PlanId::parse("plan_0000000000000000000000000a")
    }

    fn item() -> Result<ItemId, crate::replen_core::IdError> {
        ItemId::parse("item_0000000000000000000000000a")
    }

    #[test]
    fn a_spend_names_a_session_and_an_agent() -> Result<(), Box<dyn std::error::Error>> {
        let attribution = Attribution::new(session()?, "implementer")?;
        assert_eq!(attribution.session(), session()?);
        assert_eq!(attribution.agent(), "implementer");
        assert_eq!(attribution.plan(), None);
        assert_eq!(attribution.item(), None);
        Ok(())
    }

    #[test]
    fn a_blank_agent_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let refused = Attribution::new(session()?, "   ");
        assert_eq!(
            refused,
            Err(BudgetError::AttributionIncomplete { field: "agent" })
        );
        let empty = Attribution::new(session()?, String::new());
        assert_eq!(
            empty,
            Err(BudgetError::AttributionIncomplete { field: "agent" })
        );
        Ok(())
    }

    #[test]
    fn the_optional_axes_are_carried_when_given() -> Result<(), Box<dyn std::error::Error>> {
        let attribution = Attribution::new(session()?, "coordinator")?
            .with_plan(plan()?)
            .with_item(item()?);
        assert_eq!(attribution.plan(), Some(plan()?));
        assert_eq!(attribution.item(), Some(item()?));
        Ok(())
    }

    #[test]
    fn a_charge_separates_the_outstanding_from_the_overrun() {
        let charge = Charge {
            reserved: 1_000,
            settled: 1_000,
            spent: 1_300,
        };
        assert_eq!(charge.outstanding(), 0);
        assert_eq!(charge.overrun(), 300);

        let live = Charge {
            reserved: 1_000,
            settled: 400,
            spent: 300,
        };
        assert_eq!(live.outstanding(), 600);
        assert_eq!(live.overrun(), 0);
    }
}
