//! What the scheduler is asked to run, and the two small names it needs.
//!
//! A [`Job`] is the board's item reduced to what a scheduling decision reads:
//! identity, plan and ceiling, the session and role the reservation is
//! attributed to, the model and worktree the run will use, the dependency
//! edges, the declared scope and exclusive keys, the graph impact set, the
//! size, the effort, the reserve and the delegation depth.
//!
//! # It is built from the plan, not beside it
//!
//! [`Job::from_plan`] is the only constructor that is aware of the board. It
//! asks [`Plan::readiness`] for the ready set - dependencies done, no declared
//! block, no withdrawn dependency - and refuses an item that is not open, an
//! exhausted attempt ceiling, a negative declaration, or a plan whose ceiling
//! is negative. A caller that builds a `Job` by hand is asserting the same
//! facts; the type has public fields because it is data, and the scheduler
//! re-checks the ones it can.
//!
//! # Two names
//!
//! [`ModelKey`] is `(provider, model)`, the key of a rate bucket and the model
//! the plan names. [`Priority`] is the class the ordering uses before age: a
//! larger value runs sooner, and the starvation guard raises it by one. Neither
//! has anything to do with routing; the caller supplies both.

use crate::replen_budget::Attribution;
use crate::replen_core::{ItemId, PlanId, SessionId};
use crate::replen_plan::{Effort, ExclusiveKey, Glob, Plan, ShapeError, Size, WorktreePath};

use crate::replen_scheduler::conflict::{exclusive_conflict, impact_conflict, scope_conflict};
use crate::replen_scheduler::error::Refusal;
use crate::replen_scheduler::impact::{ImpactIndex, ImpactSet};

/// What a model is called in a plan and in a rate table.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ModelKey {
    provider: String,
    model: String,
}

impl ModelKey {
    /// Build a key from a provider and a model.
    ///
    /// # Errors
    ///
    /// [`ShapeError`] for an empty component, or one containing whitespace or
    /// a control character. The key is an identity and a rate-table key, so a
    /// stray space is a second bucket nobody configured.
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Result<Self, ShapeError> {
        let provider = provider.into();
        let model = model.into();
        check_component("model provider", &provider)?;
        check_component("model name", &model)?;
        Ok(Self { provider, model })
    }

    /// The provider.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// The model.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }
}

impl core::fmt::Display for ModelKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

fn check_component(kind: &'static str, text: &str) -> Result<(), ShapeError> {
    if text.is_empty() {
        return Err(ShapeError {
            kind,
            text: text.to_owned(),
            reason: "it is empty",
        });
    }
    if text
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(ShapeError {
            kind,
            text: text.to_owned(),
            reason: "it contains whitespace or a control character",
        });
    }
    Ok(())
}

/// The class an item competes in.
///
/// A larger value runs sooner. [`Priority::NORMAL`] is zero, which is where an
/// item with no declared priority starts; the starvation guard promotes a
/// waiting item by one class, and the promotion is reported in the dispatch
/// reason.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Priority(u8);

impl Priority {
    /// The ordinary class.
    pub const NORMAL: Self = Self(0);

    /// A class from its number.
    #[must_use]
    pub const fn new(value: u8) -> Self {
        Self(value)
    }

    /// The number.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }

    /// One class more urgent, saturating at the top.
    #[must_use]
    pub const fn promote(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl core::fmt::Display for Priority {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The run facts a plan item does not carry.
///
/// The plan says what an item may touch and what it may cost. It does not say
/// which model will run it, which lane it holds, who is asking, or how deep the
/// delegation is: those are decided at dispatch. This type is that decision,
/// handed in as data so the scheduler never consults routing or a lane store.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Assignment {
    /// The session the run will use.
    pub session: SessionId,
    /// The agent role the run is attributed to, such as `implementer`.
    pub agent: String,
    /// The model the request goes to.
    pub model: ModelKey,
    /// The worktree the run will hold.
    pub worktree: WorktreePath,
    /// The item's class before starvation.
    pub priority: Priority,
    /// The delegation depth: the coordinator is zero, a direct child is one.
    pub depth: u32,
}

impl Assignment {
    /// An assignment at ordinary priority and depth one.
    #[must_use]
    pub fn new(
        session: SessionId,
        agent: impl Into<String>,
        model: ModelKey,
        worktree: WorktreePath,
    ) -> Self {
        Self {
            session,
            agent: agent.into(),
            model,
            worktree,
            priority: Priority::NORMAL,
            depth: 1,
        }
    }

    /// The same assignment in another class.
    #[must_use]
    pub const fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    /// The same assignment at another depth.
    #[must_use]
    pub const fn with_depth(mut self, depth: u32) -> Self {
        self.depth = depth;
        self
    }
}

/// One item, ready to be considered.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Job {
    /// The item.
    pub id: ItemId,
    /// The plan it belongs to.
    pub plan: PlanId,
    /// The plan's declared ceiling, in credits.
    pub plan_ceiling: u64,
    /// The session, role, plan and item every reservation is attributed to.
    pub attribution: Attribution,
    /// The model the run uses.
    pub model: ModelKey,
    /// The worktree the run holds.
    pub worktree: WorktreePath,
    /// The dependencies the plan recorded.
    pub deps: Vec<ItemId>,
    /// The paths the item may touch.
    pub scope: Vec<Glob>,
    /// The keys at most one concurrent item may hold.
    pub exclusive: Vec<ExclusiveKey>,
    /// The graph impact set computed from `scope`.
    pub impact: ImpactSet,
    /// The item's size, whose weight is the reservation floor.
    pub size: Size,
    /// The item's effort class, used as the ordering class.
    pub effort: Effort,
    /// The credits the dispatch reserves.
    pub reserve_credits: u64,
    /// The class before starvation.
    pub priority: Priority,
    /// The delegation depth.
    pub depth: u32,
}

impl Job {
    /// Build the job for one plan item.
    ///
    /// The readiness answer is [`Plan::readiness`] itself: a dependency that
    /// is not closed as `done`, a cancelled or superseded dependency, a
    /// declared block, or a non-open item is refused here and never reaches
    /// the queue. The reserve is the declared `budget_reserve`, raised to the
    /// item's size weight when the declaration is smaller, because a credit is
    /// the wave's unit and a dispatch without a positive reservation spends
    /// without a ceiling.
    ///
    /// # Errors
    ///
    /// [`Refusal::UnknownItem`], [`Refusal::NotReady`],
    /// [`Refusal::AttemptsExhausted`], [`Refusal::NegativeReserve`],
    /// [`Refusal::NegativeCeiling`] or [`Refusal::Attribution`].
    pub fn from_plan(
        plan: &Plan,
        item: ItemId,
        assignment: Assignment,
        impact: &ImpactIndex,
    ) -> Result<Self, Refusal> {
        let work = plan.get(item).ok_or(Refusal::UnknownItem { item })?;
        let readiness = plan
            .readiness(item)
            .map_err(|_| Refusal::UnknownItem { item })?;
        if !readiness.is_ready() {
            return Err(Refusal::NotReady { item, readiness });
        }
        if work.attempts >= work.max_attempts {
            return Err(Refusal::AttemptsExhausted {
                item,
                attempts: work.attempts,
                max: work.max_attempts,
            });
        }
        let ceiling =
            u64::try_from(plan.budget_ceiling()).map_err(|_| Refusal::NegativeCeiling {
                plan: plan.id(),
                ceiling: plan.budget_ceiling(),
            })?;
        let declared =
            u64::try_from(work.budget_reserve).map_err(|_| Refusal::NegativeReserve {
                item,
                declared: work.budget_reserve,
            })?;
        let reserve_credits = declared.max(u64::from(work.size.weight()));
        let attribution = Attribution::new(assignment.session, assignment.agent)
            .map_err(|error| Refusal::Attribution { error })?
            .with_plan(plan.id())
            .with_item(item);
        Ok(Self {
            id: item,
            plan: plan.id(),
            plan_ceiling: ceiling,
            attribution,
            model: assignment.model,
            worktree: assignment.worktree,
            deps: work.deps.clone(),
            scope: work.scope.clone(),
            exclusive: work.exclusive.clone(),
            impact: impact.impact(&work.scope),
            size: work.size,
            effort: work.effort,
            reserve_credits,
            priority: assignment.priority,
            depth: assignment.depth,
        })
    }

    /// Why this job and `other` cannot share a wave, if they cannot.
    ///
    /// Scope first, then exclusive keys, then impact: the order is the same as
    /// the module documentation, so the reason a caller sees is the first one
    /// the declared data supports.
    #[must_use]
    pub fn conflict(&self, other: &Self) -> Option<crate::replen_scheduler::conflict::Conflict> {
        scope_conflict(&self.scope, &other.scope)
            .or_else(|| exclusive_conflict(&self.exclusive, &other.exclusive))
            .or_else(|| impact_conflict(&self.impact, &other.impact))
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_core::{SessionId, WORKSPACE_MARKER};

    use super::*;

    #[test]
    fn a_model_key_names_a_provider_and_a_model() {
        let key = match ModelKey::new("synthetic", "deepseek-v4.1-flash") {
            Ok(key) => key,
            Err(error) => panic!("the fixture key should parse: {error}"),
        };
        assert_eq!(key.provider(), "synthetic");
        assert_eq!(key.model(), "deepseek-v4.1-flash");
        assert_eq!(key.to_string(), "synthetic/deepseek-v4.1-flash");
        assert!(ModelKey::new("", "model").is_err());
        assert!(ModelKey::new("provider", "a model").is_err());
    }

    #[test]
    fn a_priority_promotes_by_one_and_saturates() {
        assert_eq!(Priority::NORMAL.promote(), Priority::new(1));
        assert_eq!(Priority::new(u8::MAX).promote(), Priority::new(u8::MAX));
    }

    #[test]
    fn an_assignment_starts_at_ordinary_priority_and_depth_one() {
        let session = match SessionId::parse("sess_0000000000000000000000000a") {
            Ok(session) => session,
            Err(error) => panic!("the fixture session should parse: {error}"),
        };
        let model = match ModelKey::new("synthetic", "deepseek-v4.1-flash") {
            Ok(model) => model,
            Err(error) => panic!("the fixture model should parse: {error}"),
        };
        let worktree = match WorktreePath::parse(format!("{WORKSPACE_MARKER}/worktrees/A6.8")) {
            Ok(worktree) => worktree,
            Err(error) => panic!("the fixture worktree should parse: {error}"),
        };
        let assignment = Assignment::new(session, "implementer", model, worktree);
        assert_eq!(assignment.priority, Priority::NORMAL);
        assert_eq!(assignment.depth, 1);
        assert_eq!(assignment.agent, "implementer");
    }
}
