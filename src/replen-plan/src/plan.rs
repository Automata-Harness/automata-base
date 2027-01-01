//! The plan: a set of items, their graph, and the one door mutations go
//! through.
//!
//! # In memory, on purpose
//!
//! The plan is held in memory and the export is the persistence seam. There is
//! no file-backed store here and there is no event store here, because
//! `replen-store` is not a dependency of this crate and should not become one:
//! what makes a plan correct is validation, and validation must be runnable in
//! a test with no database, no filesystem and no clock. So the shape is:
//!
//! ```text
//!   Command  ->  Plan::apply  ->  ItemChange  ->  caller persists
//!                    |
//!                    +-- validates the result before keeping it
//! ```
//!
//! [`Plan::apply`] returns the change it made and the caller decides where it
//! goes: the event log (A6.x, via the mapping that lives outside this crate),
//! the git-tracked export (`plans/<name>.toml` under the marker), or both. A
//! caller that keeps neither has still been told exactly what happened.
//!
//! # Two ways a plan can be wrong, and the same answer to both
//!
//! A plan built by a program can be wrong because the program asked for
//! something illegal; a plan read from a file can be wrong because a human typed
//! it. Both are [`crate::replen_plan::validate()`]'s, and [`Plan::apply`] runs it on the state
//! a command *would* produce, before producing it. That is why the store cannot
//! hold an incoherent item: the only door checks the room before you walk in.
//!
//! One consequence is worth stating plainly. Validation is of the whole plan,
//! not of the item being changed, so a plan that is already broken refuses every
//! write until it is repaired. That is deliberate: a write is not the moment to
//! discover that some other item has been stale since Tuesday, and a store that
//! wrote anyway would be a store that can be used to launder an incoherent plan
//! one edit at a time.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_core::{ItemId, PlanId};

use crate::replen_plan::error::Refusal;
use crate::replen_plan::event::{Command, Gate, ItemChange, Operation, Trigger};
use crate::replen_plan::item::{PlanName, WorkItem};
use crate::replen_plan::state::{Block, ItemState, Outcome, Readiness, Role, Verdict};
use crate::replen_plan::validate::{SkillCatalog, Violations, validate};

/// A dependency cycle, as the shortest walk that closes it.
///
/// `path` starts and ends at the same item, so `[a, b, a]` reads as "a waits on
/// b, and b waits on a". Reported rather than merely detected, because the plan
/// agent's next move is to break exactly one edge and it cannot choose without
/// knowing which ones.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cycle {
    /// The items in the cycle, first repeated at the end.
    pub path: Vec<ItemId>,
}

impl std::fmt::Display for Cycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path: Vec<String> = self.path.iter().map(ToString::to_string).collect();
        write!(f, "dependency cycle: {}", path.join(" -> "))
    }
}

impl std::error::Error for Cycle {}

/// The plan: every item of one milestone, and the graph they form.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Plan {
    id: PlanId,
    name: PlanName,
    budget_ceiling: i64,
    items: BTreeMap<ItemId, WorkItem>,
}

impl Plan {
    /// An empty plan.
    ///
    /// The ceiling is a declaration, not an allocation: it is what the plan
    /// says its items may collectively reserve. Enforcing it at dispatch time
    /// is the scheduler's job (A6.8).
    #[must_use]
    pub const fn new(id: PlanId, name: PlanName, budget_ceiling: i64) -> Self {
        Self {
            id,
            name,
            budget_ceiling,
            items: BTreeMap::new(),
        }
    }

    /// Rebuild a plan from its parts. The export uses this; nothing else should.
    #[must_use]
    pub(crate) const fn from_parts(
        id: PlanId,
        name: PlanName,
        budget_ceiling: i64,
        items: BTreeMap<ItemId, WorkItem>,
    ) -> Self {
        Self {
            id,
            name,
            budget_ceiling,
            items,
        }
    }

    /// The plan's identity.
    #[must_use]
    pub const fn id(&self) -> PlanId {
        self.id
    }

    /// The name it exports to.
    #[must_use]
    pub const fn name(&self) -> &PlanName {
        &self.name
    }

    /// The declared budget ceiling.
    #[must_use]
    pub const fn budget_ceiling(&self) -> i64 {
        self.budget_ceiling
    }

    /// The items, in identifier order.
    pub fn items(&self) -> impl Iterator<Item = &WorkItem> {
        self.items.values()
    }

    /// One item, if it is in the plan.
    #[must_use]
    pub fn get(&self, id: ItemId) -> Option<&WorkItem> {
        self.items.get(&id)
    }

    /// How many items the plan holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the plan holds no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Validate the plan against a skill catalog.
    #[must_use]
    pub fn validate(&self, skills: &dyn SkillCatalog) -> Violations {
        validate(self, skills)
    }

    /// Whether an item may be dispatched now, derived from the graph.
    ///
    /// Never stored and never cached: every call walks the dependencies again,
    /// because the answer changes the moment a dependency closes and a cached
    /// answer is the bug this design exists to prevent.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when `id` is not in this plan.
    pub fn readiness(&self, id: ItemId) -> Result<Readiness, Refusal> {
        let item = self.get(id).ok_or(Refusal::UnknownItem { item: id })?;
        if item.state != ItemState::Open {
            return Ok(Readiness::NotOpen { state: item.state });
        }
        for dep in &item.deps {
            let Some(dependency) = self.get(*dep) else {
                // A dependency the plan does not contain is a missing-dependency
                // violation, not a readiness answer. Readiness is asked of a
                // plan that validated; reporting the same defect twice, under a
                // misleading name, helps nobody.
                continue;
            };
            if dependency.state != ItemState::Closed {
                return Ok(Readiness::Blocked {
                    reason: Block::OpenDependency { item: *dep },
                });
            }
            match dependency.outcome {
                Some(Outcome::Done) => {}
                Some(outcome) => {
                    return Ok(Readiness::Blocked {
                        reason: Block::WithdrawnDependency {
                            item: *dep,
                            outcome,
                        },
                    });
                }
                None => {
                    return Ok(Readiness::Blocked {
                        reason: Block::UnrecordedOutcome { item: *dep },
                    });
                }
            }
        }
        if let Some(reason) = &item.blocked_by {
            return Ok(Readiness::Blocked {
                reason: Block::Declared {
                    reason: reason.clone(),
                },
            });
        }
        Ok(Readiness::Ready)
    }

    /// Every open item that may be dispatched now, in identifier order.
    #[must_use]
    pub fn ready_set(&self) -> Vec<ItemId> {
        self.items
            .keys()
            .copied()
            .filter(|id| self.readiness(*id).is_ok_and(|ready| ready.is_ready()))
            .collect()
    }

    /// The items in dependency order, grouped by wave.
    ///
    /// A wave is a set of items whose dependencies are all in earlier waves, so
    /// everything in one wave may run at once as far as the graph is concerned.
    /// Each wave is sorted by identifier, and the sort is what makes the export
    /// and every report built from it reproducible.
    ///
    /// A dependency the plan does not contain is treated as satisfied here:
    /// `validate` reports it as a missing dependency, and calling it a cycle
    /// would report one defect twice under the wrong name.
    ///
    /// # Errors
    ///
    /// Returns [`Cycle`] when the dependency graph cannot be ordered.
    pub fn waves(&self) -> Result<Vec<Vec<ItemId>>, Cycle> {
        let mut placed: BTreeSet<ItemId> = BTreeSet::new();
        let mut remaining: BTreeSet<ItemId> = self.items.keys().copied().collect();
        let mut waves: Vec<Vec<ItemId>> = Vec::new();

        loop {
            let ready: Vec<ItemId> = remaining
                .iter()
                .copied()
                .filter(|id| self.dependencies_placed(*id, &placed))
                .collect();
            if ready.is_empty() {
                break;
            }
            for id in &ready {
                placed.insert(*id);
                remaining.remove(id);
            }
            waves.push(ready);
        }

        if remaining.is_empty() {
            Ok(waves)
        } else {
            Err(self.cycle_from(&remaining))
        }
    }

    /// Whether every dependency of `id` that the plan contains is already placed.
    fn dependencies_placed(&self, id: ItemId, placed: &BTreeSet<ItemId>) -> bool {
        self.get(id).is_some_and(|item| {
            item.deps
                .iter()
                .all(|dep| !self.items.contains_key(dep) || placed.contains(dep))
        })
    }

    /// Walk one cycle out of the items that could not be ordered.
    ///
    /// Every unplaced item has at least one unplaced dependency - otherwise it
    /// would have been placed - so following the smallest such dependency
    /// always continues, and a finite graph must therefore revisit an item. The
    /// walk is deterministic: it starts at the smallest identifier and always
    /// follows the smallest, so two runs on one plan report the same cycle.
    fn cycle_from(&self, remaining: &BTreeSet<ItemId>) -> Cycle {
        let Some(start) = remaining.iter().next().copied() else {
            return Cycle { path: Vec::new() };
        };
        let mut seen: BTreeMap<ItemId, usize> = BTreeMap::new();
        let mut walk: Vec<ItemId> = Vec::new();
        let mut current = start;
        loop {
            if let Some(position) = seen.get(&current) {
                let mut path = walk[*position..].to_vec();
                path.push(current);
                return Cycle { path };
            }
            seen.insert(current, walk.len());
            walk.push(current);
            current = self
                .get(current)
                .and_then(|item| {
                    item.deps
                        .iter()
                        .copied()
                        .filter(|dep| remaining.contains(dep))
                        .min()
                })
                .unwrap_or(current);
        }
    }

    /// Apply one command: check the actor, build the result, validate it, keep
    /// it.
    ///
    /// The order matters and is the review checklist's first line. Nothing is
    /// written until validation has passed on the state that would be written,
    /// so a refused command leaves the plan exactly as it was, down to the wave
    /// order and the readiness answers a caller already read.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when the actor may not perform the command's
    /// operation, when the command is illegal from the item's current state or
    /// content, or when the plan the command would produce does not validate.
    pub fn apply(
        &mut self,
        command: Command,
        skills: &dyn SkillCatalog,
    ) -> Result<ItemChange, Refusal> {
        let actor = command.actor();
        let operation = command.operation();
        let id = command.item();
        let trigger = command.trigger();

        let permitted = match operation {
            Operation::MutateContent => actor.may_mutate_content(),
            Operation::DriveTransition => actor.may_drive_transition(),
        };
        if !permitted {
            return Err(Refusal::ActorNotPermitted {
                actor,
                operation,
                item: id,
            });
        }

        let before = self.items.get(&id).cloned();
        let after = self.build(command, before.as_ref())?;

        let mut candidate = self.clone();
        candidate.items.insert(id, after.clone());
        let violations = validate(&candidate, skills);
        if !violations.is_empty() {
            return Err(Refusal::Invalid { violations });
        }

        self.items.insert(id, after.clone());
        Ok(ItemChange {
            plan: self.id,
            item: id,
            actor,
            trigger,
            before,
            after,
        })
    }

    /// The item as the command would leave it, or the reason it cannot.
    fn build(&self, command: Command, before: Option<&WorkItem>) -> Result<WorkItem, Refusal> {
        match command {
            Command::Create { item, .. } => self.create(item),
            Command::Revise { item, .. } => self.revise(item, before),
            Command::Start {
                item,
                worktree,
                branch,
                unblock,
                ..
            } => {
                let mut next = Self::transition(item, before, Trigger::Start)?;
                // Two questions, and the table only answers the first. `start`
                // begins from `open`; readiness says whether there is anything
                // to begin. A graph reason - a dependency that has not landed,
                // one whose premise was withdrawn, one that closed without
                // saying how - always refuses, because a start cannot repair the
                // graph. A declared block refuses unless the caller names it,
                // which is the coordinator saying the obstacle is gone; naming
                // it is what keeps a start from erasing a note it never read.
                match self.readiness(item)? {
                    Readiness::Blocked {
                        reason: Block::Declared { reason },
                    } if unblock.as_deref() == Some(reason.as_str()) => {}
                    Readiness::Blocked { reason } => {
                        return Err(Refusal::NotReady { item, reason });
                    }
                    Readiness::Ready | Readiness::NotOpen { .. } => {}
                }
                next.state = ItemState::InProgress;
                next.worktree = Some(worktree);
                next.branch = Some(branch);
                next.blocked_by = None;
                next.attempts = next.attempts.saturating_add(1);
                Ok(next)
            }
            Command::Report { item, commit, .. } => {
                let mut next = Self::transition(item, before, Trigger::Report)?;
                next.state = ItemState::InReview;
                next.commit = Some(commit);
                next.verdict = None;
                next.findings.clear();
                Ok(next)
            }
            Command::Verdict { item, verdict, .. } => {
                let mut next = Self::transition(item, before, Trigger::Verdict)?;
                next.state = ItemState::InReview;
                next.verdict = Some(verdict);
                Ok(next)
            }
            Command::Block { item, reason, .. } => {
                if reason.trim().is_empty() {
                    return Err(Refusal::BlankBlockReason { item });
                }
                let mut next = Self::transition(item, before, Trigger::Block)?;
                next.state = ItemState::Open;
                next.blocked_by = Some(reason);
                next.worktree = None;
                next.branch = None;
                next.findings.clear();
                Ok(next)
            }
            Command::Fail { item, findings, .. } => {
                if !crate::replen_plan::item::Finding::any_blocking(&findings) {
                    return Err(Refusal::NoBlockingFinding { item });
                }
                let mut next = Self::transition(item, before, Trigger::Fail)?;
                next.state = ItemState::InProgress;
                next.findings = findings;
                next.verdict = None;
                next.commit = None;
                Ok(next)
            }
            Command::Merge {
                item,
                merge_commit,
                gate,
                ..
            } => {
                if gate != Gate::Green {
                    return Err(Refusal::GateNotGreen { item });
                }
                let mut next = Self::transition(item, before, Trigger::Merge)?;
                if next.verdict != Some(Verdict::Pass) {
                    return Err(Refusal::NotPassed { item });
                }
                next.state = ItemState::Closed;
                next.outcome = Some(Outcome::Done);
                next.merge_commit = Some(merge_commit);
                next.verdict = None;
                next.worktree = None;
                next.branch = None;
                Ok(next)
            }
            Command::Close { item, close, .. } => {
                let mut next = Self::transition(item, before, Trigger::Close)?;
                next.state = ItemState::Closed;
                next.outcome = Some(close.outcome());
                next.superseded_by = close.superseded_by();
                next.verdict = None;
                next.worktree = None;
                next.branch = None;
                next.blocked_by = None;
                next.findings.clear();
                Ok(next)
            }
        }
    }

    /// Apply a create, refusing a duplicate, an item that belongs elsewhere, or
    /// one that arrives with a position already written.
    ///
    /// The last is the whole of what a create may not do. A [`Command::Create`]
    /// carries a whole [`WorkItem`], so at the type level "a new item" and "a
    /// new item that is already closed, reviewed and merged" are one shape; the
    /// difference is that the second fabricates the history a review and a gate
    /// were supposed to produce, and it is expressible by [`Role::Plan`], which
    /// may not drive a transition at all. So the item a create carries must be
    /// the item [`WorkItem::new`] describes - `open`, no lane, no ledger - and
    /// anything else is [`Refusal::CreateWritesPosition`] naming the field.
    fn create(&self, item: WorkItem) -> Result<WorkItem, Refusal> {
        if self.items.contains_key(&item.id) {
            return Err(Refusal::DuplicateItem { item: item.id });
        }
        self.belongs_here(&item)?;
        // The item as a fresh one is shaped. `position_difference` reads only
        // the position half, so every content field is the caller's to set.
        let fresh = WorkItem::new(item.id, item.plan, item.title.clone());
        if let Some(field) = position_difference(&fresh, &item) {
            return Err(Refusal::CreateWritesPosition {
                item: item.id,
                field,
            });
        }
        Ok(item)
    }

    /// Apply a content revision, refusing a position change.
    fn revise(&self, item: WorkItem, before: Option<&WorkItem>) -> Result<WorkItem, Refusal> {
        let existing = before.ok_or(Refusal::UnknownItem { item: item.id })?;
        self.belongs_here(&item)?;
        // The creator is identity, not content and not position: it is
        // written once, by the create, and every later read of it is a
        // human gate. A revise that changed it would rewrite the answer
        // to "may this be withdrawn without asking".
        if existing.creator != item.creator {
            return Err(Refusal::CreatorRevised { item: item.id });
        }
        if let Some(field) = position_difference(existing, &item) {
            return Err(Refusal::ContentChangesState {
                item: item.id,
                field,
            });
        }
        Ok(item)
    }

    /// Check that the item is in this plan, then that the transition is legal
    /// from where it is.
    fn transition(
        id: ItemId,
        before: Option<&WorkItem>,
        trigger: Trigger,
    ) -> Result<WorkItem, Refusal> {
        let existing = before.ok_or(Refusal::UnknownItem { item: id })?;
        if !trigger.allowed_from().contains(&existing.state) {
            return Err(Refusal::IllegalTransition {
                item: id,
                from: existing.state,
                trigger,
            });
        }
        Ok(existing.clone())
    }

    /// Refuse an item that claims another plan.
    fn belongs_here(&self, item: &WorkItem) -> Result<(), Refusal> {
        if item.plan != self.id {
            return Err(Refusal::ItemMovedBetweenPlans {
                item: item.id,
                from: item.plan,
                to: self.id,
            });
        }
        Ok(())
    }
}

/// The first field a content edit tried to change that only a transition may
/// write.
///
/// A [`Command::Revise`] carries a whole [`WorkItem`], so "change the title" and
/// "change the state" look the same at the type level. This is where they are
/// told apart: the Plan agent owns the content, and an edit that touches a
/// position field is [`Refusal::ContentChangesState`] rather than a quiet
/// promotion of the Plan agent into the Orchestrator.
///
/// A [`Command::Create`] carries the same whole item and is told apart the same
/// way, against the shape [`WorkItem::new`] gives a fresh item: the create is
/// the one write that has no before, so "the position it arrived with" is the
/// only thing that can be compared, and it must be the default one.
///
/// The list is the ledger a transition keeps, not every field the Plan agent
/// cannot touch. `max_attempts` is deliberately absent: the attempt *count* is
/// what the orchestrator writes on a start, while the *ceiling* is a
/// declaration about how much rework the item is worth, which is content.
fn position_difference(before: &WorkItem, after: &WorkItem) -> Option<&'static str> {
    if before.state != after.state {
        return Some("state");
    }
    if before.worktree != after.worktree {
        return Some("worktree");
    }
    if before.branch != after.branch {
        return Some("branch");
    }
    if before.blocked_by != after.blocked_by {
        return Some("blocked_by");
    }
    if before.verdict != after.verdict {
        return Some("verdict");
    }
    if before.outcome != after.outcome {
        return Some("outcome");
    }
    if before.commit != after.commit {
        return Some("commit");
    }
    if before.merge_commit != after.merge_commit {
        return Some("merge_commit");
    }
    if before.findings != after.findings {
        return Some("findings");
    }
    if before.attempts != after.attempts {
        return Some("attempts");
    }
    if before.superseded_by != after.superseded_by {
        return Some("superseded_by");
    }
    None
}

/// Whether a role may act at all, as the authority table states it.
///
/// Exposed because a tool layer (A6.3) refuses a call before building a command
/// and should refuse it with the same answer the store would give.
#[must_use]
pub const fn authority(role: Role, operation: Operation) -> bool {
    match operation {
        Operation::MutateContent => role.may_mutate_content(),
        Operation::DriveTransition => role.may_drive_transition(),
    }
}
