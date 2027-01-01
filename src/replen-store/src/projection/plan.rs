//! The plan projection: the items of a plan and the state each one is in.
//!
//! The plan is a graph of items, and its state is derived from transitions, not
//! stored. A transition carries the state it claims to leave, so a projection
//! can refuse a stale one: two transitions out of `open` mean the log has been
//! written by two writers that did not agree, and applying both would silently
//! pick a winner.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::replen_core::{NodeId, PlanId};
use crate::replen_events::{Event, ItemState, Payload, Seq};

use crate::replen_store::error::ProjectionError;
use crate::replen_store::fingerprint::{Canonical, quote};

/// What one plan item looks like, derived from its events.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanNodeSummary {
    /// The item.
    pub id: NodeId,
    /// What it is for.
    pub title: String,
    /// The state it is in now.
    pub state: ItemState,
    /// The position of the event that created it.
    pub created_seq: Seq,
    /// The position of the last event that named it.
    pub last_seq: Seq,
    /// How many times it has changed state.
    pub transitions: u32,
}

/// One plan and its items.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanSummary {
    /// The plan.
    pub id: PlanId,
    /// The position of the first item created in it.
    pub created_seq: Seq,
    /// The items, in identifier order.
    pub nodes: BTreeMap<NodeId, PlanNodeSummary>,
}

impl PlanSummary {
    /// How many items are in the plan.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the plan has no items yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// How many items are in a given state.
    #[must_use]
    pub fn count(&self, state: ItemState) -> usize {
        self.nodes
            .values()
            .filter(|node| node.state == state)
            .count()
    }
}

/// Every plan the log names.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct PlanProjection {
    plans: BTreeMap<PlanId, PlanSummary>,
}

impl PlanProjection {
    /// The summary for one plan, when it exists.
    #[must_use]
    pub fn get(&self, plan: PlanId) -> Option<&PlanSummary> {
        self.plans.get(&plan)
    }

    /// How many plans there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.plans.len()
    }

    /// Whether the log names no plan at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }

    /// Every plan, in identifier order.
    pub fn iter(&self) -> impl Iterator<Item = (&PlanId, &PlanSummary)> {
        self.plans.iter()
    }

    /// Fold one event in.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::DuplicateNode`] when an item is created
    /// twice, [`ProjectionError::UnknownPlan`] when a transition names a plan
    /// that was never created, [`ProjectionError::UnknownNode`] when it names an
    /// item the plan does not hold, and [`ProjectionError::StaleTransition`]
    /// when the item is not in the state the transition claims to leave.
    pub fn apply(&mut self, event: &Event) -> Result<(), ProjectionError> {
        match &event.payload {
            Payload::PlanItemCreated { plan, node, title } => {
                let summary = self.plans.entry(*plan).or_insert_with(|| PlanSummary {
                    id: *plan,
                    created_seq: event.seq,
                    nodes: BTreeMap::new(),
                });
                if summary.nodes.contains_key(node) {
                    return Err(ProjectionError::DuplicateNode {
                        seq: event.seq,
                        plan: *plan,
                        node: *node,
                    });
                }
                let _ = summary.nodes.insert(
                    *node,
                    PlanNodeSummary {
                        id: *node,
                        title: title.clone(),
                        state: ItemState::Open,
                        created_seq: event.seq,
                        last_seq: event.seq,
                        transitions: 0,
                    },
                );
            }
            Payload::PlanItemTransitioned {
                plan,
                node,
                from,
                to,
            } => {
                let summary = self
                    .plans
                    .get_mut(plan)
                    .ok_or(ProjectionError::UnknownPlan {
                        seq: event.seq,
                        plan: *plan,
                    })?;
                let item = summary
                    .nodes
                    .get_mut(node)
                    .ok_or(ProjectionError::UnknownNode {
                        seq: event.seq,
                        plan: *plan,
                        node: *node,
                    })?;
                if item.state != *from {
                    return Err(ProjectionError::StaleTransition {
                        seq: event.seq,
                        node: *node,
                        expected: *from,
                        found: item.state,
                    });
                }
                item.state = *to;
                item.last_seq = event.seq;
                item.transitions = item.transitions.saturating_add(1);
            }
            _ => {}
        }
        Ok(())
    }
}

impl Canonical for PlanProjection {
    fn write_canonical(&self, out: &mut String) {
        out.push_str("plans\n");
        for (id, plan) in &self.plans {
            let _ = writeln!(out, "  {id} created={}", plan.created_seq);
            for (node, item) in &plan.nodes {
                let _ = writeln!(
                    out,
                    "    {node} title={} state={} created={} last={} transitions={}",
                    quote(&item.title),
                    item.state,
                    item.created_seq,
                    item.last_seq,
                    item.transitions
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_store::projection::tests::{event_at, node, plan, seq};

    fn created(plan_id: PlanId, node_id: NodeId) -> Payload {
        Payload::PlanItemCreated {
            plan: plan_id,
            node: node_id,
            title: String::from("an item"),
        }
    }

    fn transition(from: ItemState, to: ItemState) -> Payload {
        Payload::PlanItemTransitioned {
            plan: plan(0),
            node: node(0),
            from,
            to,
        }
    }

    #[test]
    fn a_created_item_starts_open() -> Result<(), ProjectionError> {
        let mut projection = PlanProjection::default();
        projection.apply(&event_at(1, created(plan(0), node(0))))?;
        let summary = projection
            .get(plan(0))
            .cloned()
            .unwrap_or_else(|| panic!("the plan should exist"));
        assert_eq!(summary.count(ItemState::Open), 1);
        assert_eq!(summary.created_seq, seq(1));
        Ok(())
    }

    #[test]
    fn a_transition_moves_the_item_and_is_counted() -> Result<(), ProjectionError> {
        let mut projection = PlanProjection::default();
        projection.apply(&event_at(1, created(plan(0), node(0))))?;
        projection.apply(&event_at(
            2,
            transition(ItemState::Open, ItemState::InProgress),
        ))?;
        let summary = projection
            .get(plan(0))
            .cloned()
            .unwrap_or_else(|| panic!("the plan should exist"));
        assert_eq!(summary.count(ItemState::InProgress), 1);
        assert_eq!(summary.count(ItemState::Open), 0);
        let item = summary.nodes.get(&node(0)).cloned();
        assert_eq!(item.map(|item| item.transitions), Some(1));
        Ok(())
    }

    #[test]
    fn a_stale_transition_is_refused() -> Result<(), ProjectionError> {
        let mut projection = PlanProjection::default();
        projection.apply(&event_at(1, created(plan(0), node(0))))?;
        projection.apply(&event_at(
            2,
            transition(ItemState::Open, ItemState::InProgress),
        ))?;
        // The second writer thinks the item is still open.
        let refused =
            projection.apply(&event_at(3, transition(ItemState::Open, ItemState::Closed)));
        assert!(
            matches!(
                refused,
                Err(ProjectionError::StaleTransition {
                    expected: ItemState::Open,
                    found: ItemState::InProgress,
                    ..
                })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn a_transition_for_an_unknown_plan_or_item_is_refused() {
        let mut projection = PlanProjection::default();
        let no_plan = projection.apply(&event_at(
            1,
            transition(ItemState::Open, ItemState::InProgress),
        ));
        assert!(
            matches!(no_plan, Err(ProjectionError::UnknownPlan { .. })),
            "unexpected: {no_plan:?}"
        );

        let mut projection = PlanProjection::default();
        let created_ok = projection.apply(&event_at(1, created(plan(0), node(0))));
        assert!(created_ok.is_ok());
        let no_item = projection.apply(&event_at(
            2,
            Payload::PlanItemTransitioned {
                plan: plan(0),
                node: node(5),
                from: ItemState::Open,
                to: ItemState::InProgress,
            },
        ));
        assert!(
            matches!(no_item, Err(ProjectionError::UnknownNode { .. })),
            "unexpected: {no_item:?}"
        );
    }

    #[test]
    fn creating_the_same_item_twice_is_refused() -> Result<(), ProjectionError> {
        let mut projection = PlanProjection::default();
        projection.apply(&event_at(1, created(plan(0), node(0))))?;
        let again = projection.apply(&event_at(2, created(plan(0), node(0))));
        assert!(
            matches!(again, Err(ProjectionError::DuplicateNode { .. })),
            "unexpected: {again:?}"
        );
        Ok(())
    }
}
