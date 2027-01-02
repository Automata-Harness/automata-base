//! The Plan agent's whole surface, and nothing more.
//!
//! `SPEC.md` section 10 splits authority in two: the Plan agent owns an item's
//! *content*, the Orchestrator owns its *transitions*, and the human may do
//! both. [`crate::replen_plan::Plan::apply`] enforces that split in the store. This module is
//! the surface that sits on top of it, and it enforces the same split a second
//! time by shape rather than by check:
//!
//! | Tool | Does | Returns |
//! |---|---|---|
//! | [`Tools::create`] | adds an item, fully validated | the [`ItemChange`], which carries the new id |
//! | [`Tools::update`] | replaces the content, leaving the position alone | the [`ItemChange`] |
//! | [`Tools::estimate`] | records size and effort from a baseline plus a bounded adjustment | [`Estimated`] |
//! | [`Tools::supersede`] | creates the replacement and asks for the close | [`Supersede`] |
//! | [`Tools::cancel`] | asks for the close, and changes nothing | [`Intent`] |
//! | [`Tools::list`] | filters the board, readiness computed at call time | [`Listing`] |
//! | [`Tools::show`] | one item plus why it is or is not ready | [`Shown`] |
//!
//! # How a state transition is made unreachable
//!
//! Not by refusing one. There is no method here that takes a [`crate::replen_plan::ItemState`]
//! to write, no method that takes a [`crate::replen_plan::Trigger`], and the only two commands
//! this module can construct are the variants of the private `Write` enum -
//! `Create` and `Revise`, both [`crate::replen_plan::Operation::MutateContent`]. A transition
//! command is not representable here, so there is nothing for a guard to catch:
//! the type is the guard.
//!
//! The store's own checks are a second, independent wall: [`crate::replen_plan::Plan::apply`]
//! refuses a `Revise` that writes a position field, and refuses a content
//! operation from any actor that does not own content. Neither wall depends on
//! the other, and the tests walk both.
//!
//! [`Filter::state`] is the one place a state appears in a signature, and it
//! selects rather than writes: a filter narrows a read, and a read that changed
//! an item would not be a read.
//!
//! # Why `cancel` is an intent and not a close
//!
//! Closing an item is a transition, and this surface has none. But the Plan agent
//! does know things the Orchestrator cannot: that a scheduled item is no longer
//! wanted, that a rewritten item replaces an old one. So [`Tools::cancel`] and
//! [`Tools::supersede`] return an [`Intent`] - the item and the [`Close`] that
//! would finish it - and the Orchestrator decides whether to drive it.
//!
//! That separation is not ceremony. Withdrawing an item the *owner* created needs
//! the owner's answer first, and the answer is a human gate the Orchestrator
//! owns; a plan that could close its own items would be deciding that gate
//! itself. [`Tools::cancel`] therefore takes `&self`: it cannot change anything,
//! which is a stronger statement than a check that it does not.
//!
//! # Why every call names the actor
//!
//! Nothing the Plan agent does is anonymous. A mutation returns the
//! [`ItemChange`] the store recorded, which carries the actor, the trigger and
//! the item on both sides. A read returns a [`Shown`] or a [`Listing`] that
//! carries the asker, so an audit log can record who looked without this crate
//! owning a log of its own.

use std::collections::BTreeMap;

use crate::replen_core::{ItemId, PlanId};

use crate::replen_plan::error::Refusal;
use crate::replen_plan::estimate::{self, Adjustment, Estimate};
use crate::replen_plan::event::{Close, Command, ItemChange, Trigger};
use crate::replen_plan::item::{
    ExclusiveKey, Glob, ModelCriterion, SkillRef, WorkItem, default_max_attempts, default_roles,
};
use crate::replen_plan::plan::Plan;
use crate::replen_plan::state::{Block, BlockKind, Creator, ItemState, Readiness, Role};
use crate::replen_plan::validate::SkillCatalog;

/// The plans a surface holds, by identity.
///
/// A [`Plan`] is one milestone. The Plan agent works across the milestones it has
/// been handed, which is what makes the `plan` filter on [`Tools::list`] a real
/// question rather than a tautology.
pub type Board = BTreeMap<PlanId, Plan>;

/// The actor every call on this surface is recorded under.
///
/// Fixed, and not a constructor argument: this surface belongs to one role.
/// `SPEC.md` section 10 gives the Plan agent content and no transitions, and a
/// surface that could be built for another actor would be a surface that could be
/// built for the Orchestrator, which has its own.
pub const ACTOR: Role = Role::Plan;

/// The Plan agent's tools, over the plans it was given.
///
/// The store is borrowed rather than owned: the caller keeps the plans, decides
/// where the [`ItemChange`] it gets back is persisted (the event log, the export,
/// or both), and can hold the surface for the length of a turn.
pub struct Tools<'a> {
    plans: &'a mut Board,
    skills: &'a dyn SkillCatalog,
}

impl<'a> Tools<'a> {
    /// A surface over the given plans, resolving skills against the catalog.
    #[must_use]
    pub fn new(plans: &'a mut Board, skills: &'a dyn SkillCatalog) -> Self {
        Self { plans, skills }
    }

    /// Add an item, fully validated, and return it with the identifier it was
    /// given.
    ///
    /// The draft names its plan and its creator, and both are required: the plan
    /// because a plan agent that does not say which milestone it is writing to
    /// does not know what it is doing, and the creator because the orchestrator's
    /// human gates are defined in terms of it.
    ///
    /// Validation is [`crate::replen_plan::Plan::apply`]'s, over the whole plan as it would be
    /// after the write, so a refused create leaves the plan untouched and hands
    /// back every violation at once.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownPlan`] when the draft names a plan on the
    /// board it does not have, [`Refusal::DuplicateItem`] when the plan already
    /// holds the draft's identifier, and [`Refusal::Invalid`] when the plan the
    /// item would join does not validate.
    pub fn create(&mut self, draft: Draft) -> Result<ItemChange, Refusal> {
        let id = draft.id.unwrap_or_else(ItemId::generate);
        let item = draft.into_item(id);
        self.write(Write::Create(item))
    }

    /// Replace an item's content, leaving where it is alone.
    ///
    /// The revision carries content and nothing else: it has no field for the
    /// state, the lane, the verdict, the outcome, the findings, the attempt count
    /// or the creator, so there is no way to express an edit to them. The item's
    /// size and effort are the estimate's ([`Tools::estimate`]) and are not in a
    /// [`Revision`] either.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when no plan on the board holds `id`,
    /// [`Refusal::UnknownPlan`] when the item's plan is not on the board, and
    /// [`Refusal::Invalid`] when the revised item's plan does not validate.
    pub fn update(&mut self, id: ItemId, revision: Revision) -> Result<ItemChange, Refusal> {
        let mut item = self.item(id)?.clone();
        revision.apply_to(&mut item);
        self.write(Write::Revise(item))
    }

    /// Record size and effort from the baseline, plus the adjustment if any.
    ///
    /// The estimate is returned whole - baseline and adjustment in separate
    /// fields - and the item keeps only the two values that come out of it. The
    /// caller records the estimate beside the [`ItemChange`]; the change is the
    /// event, and the estimate is what the event is about.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when no plan on the board holds `id`,
    /// [`Refusal::UnknownPlan`] when the item's plan is not on the board, and
    /// [`Refusal::Invalid`] when the sized item's plan does not validate.
    pub fn estimate(
        &mut self,
        id: ItemId,
        adjustment: Option<Adjustment>,
    ) -> Result<Estimated, Refusal> {
        let mut item = self.item(id)?.clone();
        let history: Vec<&WorkItem> = self.plans.values().flat_map(Plan::items).collect();
        let estimate = Estimate {
            baseline: estimate::baseline(&item, history),
            adjustment,
        };
        item.size = estimate.size();
        item.effort = estimate.effort();
        let change = self.write(Write::Revise(item))?;
        Ok(Estimated { estimate, change })
    }

    /// Create the replacement for an item, and ask for the old one to be closed.
    ///
    /// Two things happen and one does not. The replacement is created and
    /// validated, and the returned [`Supersede`] carries the [`Intent`] that
    /// names the old item and the [`Close::Superseded`] that would finish it. The
    /// old item is not closed here: that is the Orchestrator's transition, and
    /// until it runs the old item is still whatever it was.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when no plan on the board holds `id`,
    /// [`Refusal::UnknownPlan`] when the item's `plan` field names a plan the
    /// board does not hold - a board is not validated when it is constructed,
    /// so a plan read from a document can hold an item that names another -
    /// [`Refusal::ItemMovedBetweenPlans`] when the draft belongs to another
    /// plan, [`Refusal::IllegalTransition`] when the item cannot close from its
    /// current state, [`Refusal::DuplicateItem`] when the replacement's
    /// identifier is already taken, and [`Refusal::Invalid`] when the
    /// replacement's plan does not validate.
    pub fn supersede(&mut self, id: ItemId, draft: Draft) -> Result<Supersede, Refusal> {
        let replaced = self.item(id)?.clone();
        if draft.plan != replaced.plan {
            return Err(Refusal::ItemMovedBetweenPlans {
                item: id,
                from: replaced.plan,
                to: draft.plan,
            });
        }
        Self::closable(&replaced)?;
        let created = self.create(draft)?;
        Ok(Supersede {
            intent: Intent {
                actor: ACTOR,
                plan: replaced.plan,
                item: id,
                close: Close::Superseded {
                    by: created.after.id,
                },
            },
            created,
        })
    }

    /// Ask for an item to be withdrawn.
    ///
    /// Nothing changes here: the item stays where it is and the returned
    /// [`Intent`] says what the Plan agent wants. The Orchestrator reads the
    /// item's [`Creator`] and decides whether the owner has to answer first,
    /// which is why this surface carries the fact and does not act on it.
    ///
    /// An item that could not be closed from where it is - a closed one, say - is
    /// refused with the store's own answer, so the Plan agent learns at the call
    /// rather than after a round trip through the Orchestrator.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when no plan on the board holds `id`,
    /// and [`Refusal::IllegalTransition`] when the item cannot close from its
    /// current state.
    pub fn cancel(&self, id: ItemId) -> Result<Intent, Refusal> {
        let item = self.item(id)?;
        Self::closable(item)?;
        Ok(Intent {
            actor: ACTOR,
            plan: item.plan,
            item: id,
            close: Close::Cancelled,
        })
    }

    /// The items the filter selects, with readiness computed now.
    ///
    /// Readiness is never read from anywhere: [`Plan::readiness`] walks the
    /// dependencies of each candidate at call time, so a listing cannot report a
    /// ready item whose dependency closed a moment ago.
    #[must_use]
    pub fn list(&self, filter: &Filter) -> Listing {
        let mut rows = Vec::new();
        for plan in self.plans.values() {
            if filter.plan.is_some_and(|wanted| wanted != plan.id()) {
                continue;
            }
            for item in plan.items() {
                if filter.state.is_some_and(|state| state != item.state) {
                    continue;
                }
                let Ok(readiness) = plan.readiness(item.id) else {
                    // An item the plan cannot answer for is an item validation
                    // reports; a listing is not the place to raise it twice.
                    continue;
                };
                if filter
                    .standing
                    .is_some_and(|standing| !standing.accepts(&readiness))
                {
                    continue;
                }
                if filter
                    .block
                    .is_some_and(|kind| readiness.block().map(Block::kind) != Some(kind))
                {
                    continue;
                }
                rows.push(Shown {
                    actor: ACTOR,
                    item: item.clone(),
                    readiness,
                });
            }
        }
        Listing { actor: ACTOR, rows }
    }

    /// One item, with why it is or is not ready.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UnknownItem`] when no plan on the board holds `id`,
    /// and [`Refusal::UnknownPlan`] when the item's plan is not on the board.
    pub fn show(&self, id: ItemId) -> Result<Shown, Refusal> {
        let item = self.item(id)?;
        let plan = self
            .plans
            .get(&item.plan)
            .ok_or(Refusal::UnknownPlan { plan: item.plan })?;
        Ok(Shown {
            actor: ACTOR,
            item: item.clone(),
            readiness: plan.readiness(id)?,
        })
    }

    /// The one door from this surface to the store, and it carries content only.
    ///
    /// Every write goes through here with a [`Write`], so the set of commands
    /// this module can send is the set of variants of that enum, and both are
    /// content operations.
    fn write(&mut self, write: Write) -> Result<ItemChange, Refusal> {
        let plan_id = write.item().plan;
        let skills = self.skills;
        let plan = self
            .plans
            .get_mut(&plan_id)
            .ok_or(Refusal::UnknownPlan { plan: plan_id })?;
        plan.apply(write.command(), skills)
    }

    /// One item, wherever on the board it is.
    fn item(&self, id: ItemId) -> Result<&WorkItem, Refusal> {
        self.plans
            .values()
            .find_map(|plan| plan.get(id))
            .ok_or(Refusal::UnknownItem { item: id })
    }

    /// Whether the Orchestrator could close the item from where it is.
    ///
    /// The tool closes nothing. It refuses an intent the store would refuse
    /// anyway, with the same typed answer, so the refusal is the store's answer
    /// and not a second opinion.
    fn closable(item: &WorkItem) -> Result<(), Refusal> {
        if Trigger::Close.allowed_from().contains(&item.state) {
            Ok(())
        } else {
            Err(Refusal::IllegalTransition {
                item: item.id,
                from: item.state,
                trigger: Trigger::Close,
            })
        }
    }
}

/// The two commands this surface can send.
///
/// Both are content operations, and that is the whole of how "no tool lets the
/// Plan agent change an item's state" is enforced by construction: a transition
/// is not representable in this enum, so no method here can express one. Adding a
/// variant that moved an item would be a change to this type, in the open, not a
/// flag somebody could pass.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Write {
    /// Add an item.
    Create(WorkItem),
    /// Replace an item's content.
    Revise(WorkItem),
}

impl Write {
    /// The item the write is about.
    const fn item(&self) -> &WorkItem {
        match self {
            Self::Create(item) | Self::Revise(item) => item,
        }
    }

    /// The command the store is asked to apply.
    ///
    /// The actor is [`ACTOR`] and not an argument: a `Command` carries who asked,
    /// and the only role that asks through this surface is the Plan agent.
    fn command(self) -> Command {
        match self {
            Self::Create(item) => Command::Create { actor: ACTOR, item },
            Self::Revise(item) => Command::Revise { actor: ACTOR, item },
        }
    }
}

/// What a `create` or a `supersede` needs to know that the content does not.
///
/// There is no [`Default`]: a draft that forgot its plan would be written
/// somewhere the caller did not choose, and a draft that forgot its creator would
/// be an item whose human gate nobody can evaluate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Draft {
    /// The identifier, when the caller has one to keep.
    ///
    /// [`None`] mints a new one. An import sets it, because an imported item's
    /// identity came from wherever it was imported from.
    pub id: Option<ItemId>,
    /// The plan the item belongs to.
    pub plan: PlanId,
    /// Who created the item. Required: there is no default.
    pub creator: Creator,
    /// What the item says.
    pub content: Revision,
}

impl Draft {
    /// A draft with the given title and creator, and nothing else declared yet.
    #[must_use]
    pub fn new(plan: PlanId, creator: Creator, title: impl Into<String>) -> Self {
        Self {
            id: None,
            plan,
            creator,
            content: Revision::new(title),
        }
    }

    /// A draft with a whole revision.
    #[must_use]
    pub const fn of(plan: PlanId, creator: Creator, content: Revision) -> Self {
        Self {
            id: None,
            plan,
            creator,
            content,
        }
    }

    /// Keep an identifier the caller already has.
    #[must_use]
    pub const fn with_id(mut self, id: ItemId) -> Self {
        self.id = Some(id);
        self
    }

    /// The item the draft describes.
    fn into_item(self, id: ItemId) -> WorkItem {
        let mut item =
            WorkItem::new(id, self.plan, self.content.title.clone()).with_creator(self.creator);
        self.content.apply_to(&mut item);
        item
    }
}

/// The content of an item, as a `create` or an `update` states it.
///
/// Content is the Plan agent's half of an item, and this type is that half made
/// explicit: it has no field for the state, the lane, the verdict, the outcome,
/// the findings, the attempt count, the creator, or the size and effort the
/// estimate owns. A revision cannot say what it does not have a field for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Revision {
    /// One line: what the item is.
    pub title: String,
    /// The paragraph that tells an implementer what to do.
    pub description: String,
    /// The commands that decide whether the item is done.
    pub acceptance: Vec<String>,
    /// The items that must close as `done` before this one may start.
    pub deps: Vec<ItemId>,
    /// The globs the item may touch.
    pub scope: Vec<Glob>,
    /// The keys at most one item per wave may hold.
    pub exclusive: Vec<ExclusiveKey>,
    /// The roles the item is scheduled for.
    pub roles: Vec<Role>,
    /// What the model that runs it must satisfy.
    pub model_criteria: Vec<ModelCriterion>,
    /// The skills the item needs, by name.
    pub skills: Vec<SkillRef>,
    /// Work credits declared for the item.
    pub budget_reserve: i64,
    /// The ceiling on the item's attempts.
    pub max_attempts: u32,
}

impl Revision {
    /// A revision with the given title and the board's defaults.
    ///
    /// The defaults are the ones [`WorkItem::new`] sets - an implementer and a
    /// reviewer, three attempts, no reserve - so a draft and a constructed item
    /// mean the same thing.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: String::new(),
            acceptance: Vec::new(),
            deps: Vec::new(),
            scope: Vec::new(),
            exclusive: Vec::new(),
            roles: default_roles(),
            model_criteria: Vec::new(),
            skills: Vec::new(),
            budget_reserve: 0,
            max_attempts: default_max_attempts(),
        }
    }

    /// The content an item currently carries.
    ///
    /// What an update starts from, so a caller changes the one field it means to
    /// change and the rest is what the item already said.
    #[must_use]
    pub fn of(item: &WorkItem) -> Self {
        Self {
            title: item.title.clone(),
            description: item.description.clone(),
            acceptance: item.acceptance.clone(),
            deps: item.deps.clone(),
            scope: item.scope.clone(),
            exclusive: item.exclusive.clone(),
            roles: item.roles.clone(),
            model_criteria: item.model_criteria.clone(),
            skills: item.skills.clone(),
            budget_reserve: item.budget_reserve,
            max_attempts: item.max_attempts,
        }
    }

    /// Set the title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Set the description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Set the acceptance list.
    #[must_use]
    pub fn with_acceptance(
        mut self,
        acceptance: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.acceptance = acceptance.into_iter().map(Into::into).collect();
        self
    }

    /// Set the dependencies.
    #[must_use]
    pub fn with_deps(mut self, deps: impl IntoIterator<Item = ItemId>) -> Self {
        self.deps = deps.into_iter().collect();
        self
    }

    /// Set the scope globs.
    #[must_use]
    pub fn with_scope(mut self, scope: impl IntoIterator<Item = Glob>) -> Self {
        self.scope = scope.into_iter().collect();
        self
    }

    /// Set the exclusive keys.
    #[must_use]
    pub fn with_exclusive(mut self, keys: impl IntoIterator<Item = ExclusiveKey>) -> Self {
        self.exclusive = keys.into_iter().collect();
        self
    }

    /// Set the roles.
    #[must_use]
    pub fn with_roles(mut self, roles: impl IntoIterator<Item = Role>) -> Self {
        self.roles = roles.into_iter().collect();
        self
    }

    /// Set the model criteria.
    #[must_use]
    pub fn with_criteria(mut self, criteria: impl IntoIterator<Item = ModelCriterion>) -> Self {
        self.model_criteria = criteria.into_iter().collect();
        self
    }

    /// Set the skills.
    #[must_use]
    pub fn with_skills(mut self, skills: impl IntoIterator<Item = SkillRef>) -> Self {
        self.skills = skills.into_iter().collect();
        self
    }

    /// Set the declared budget reserve.
    #[must_use]
    pub const fn with_reserve(mut self, reserve: i64) -> Self {
        self.budget_reserve = reserve;
        self
    }

    /// Set the attempt ceiling.
    #[must_use]
    pub const fn with_max_attempts(mut self, ceiling: u32) -> Self {
        self.max_attempts = ceiling;
        self
    }

    /// Write this content onto an item, leaving everything else as it is.
    fn apply_to(self, item: &mut WorkItem) {
        item.title = self.title;
        item.description = self.description;
        item.acceptance = self.acceptance;
        item.deps = self.deps;
        item.scope = self.scope;
        item.exclusive = self.exclusive;
        item.roles = self.roles;
        item.model_criteria = self.model_criteria;
        item.skills = self.skills;
        item.budget_reserve = self.budget_reserve;
        item.max_attempts = self.max_attempts;
    }
}

/// What the Plan agent asks the Orchestrator to do, without doing it.
///
/// The payload is [`Close`], which is exactly what [`Command::Close`] takes, so
/// the handoff is total and lossless: the Orchestrator decides whether to drive
/// it, and if it does it has everything it needs. Building that command is the
/// Orchestrator's act, not this surface's.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Intent {
    /// Who asked. The Plan agent, always.
    pub actor: Role,
    /// The plan the item is in.
    pub plan: PlanId,
    /// The item to finish.
    pub item: ItemId,
    /// How it should finish.
    pub close: Close,
}

/// A supersede: the replacement, and the close the old item is waiting for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Supersede {
    /// The replacement, created and validated.
    pub created: ItemChange,
    /// The close the Orchestrator must apply to the replaced item.
    pub intent: Intent,
}

/// An estimate, and the content change that recorded it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Estimated {
    /// The baseline and the adjustment, kept apart.
    pub estimate: Estimate,
    /// The change that wrote the two values the estimate lands on.
    pub change: ItemChange,
}

/// What a listing selects.
///
/// Every field is a filter, and the default is no filter at all: a listing with
/// an empty filter is the whole board. Readiness is a question, never a stored
/// field, so the filter is answered by walking the graph at call time.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Filter {
    /// Only items in this state.
    pub state: Option<ItemState>,
    /// Only items in this plan.
    pub plan: Option<PlanId>,
    /// Only items with this standing.
    pub standing: Option<Standing>,
    /// Only items blocked for this kind of reason.
    pub block: Option<BlockKind>,
}

/// Whether an item may be dispatched now, as a filter.
///
/// Two values and not one: "not ready" covers an item that is blocked and an item
/// that is not open, and a caller that wants the first does not want the second.
/// A caller that wants to tell them apart reads [`Readiness`] on the row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standing {
    /// Dependencies done, no declared block.
    Ready,
    /// Blocked, or not open at all.
    NotReady,
}

impl Standing {
    /// Whether a readiness answer has this standing.
    const fn accepts(self, readiness: &Readiness) -> bool {
        match self {
            Self::Ready => readiness.is_ready(),
            Self::NotReady => !readiness.is_ready(),
        }
    }
}

/// The rows a listing selected, and who asked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listing {
    /// Who asked.
    pub actor: Role,
    /// The items, in plan order and then identifier order.
    pub rows: Vec<Shown>,
}

impl Listing {
    /// How many items the filter selected.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the filter selected nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The identifiers, which is what a test asserts on.
    #[must_use]
    pub fn ids(&self) -> Vec<ItemId> {
        self.rows.iter().map(|row| row.item.id).collect()
    }
}

/// One item, and the answer to whether it may be dispatched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Shown {
    /// Who asked.
    pub actor: Role,
    /// The item, as the plan holds it.
    pub item: WorkItem,
    /// Whether it may be dispatched, computed when the call was made.
    pub readiness: Readiness,
}

impl Shown {
    /// Why the item is or is not ready, in one line.
    ///
    /// The answer is [`Readiness`]'s, spelled out: an item that is not ready is
    /// not ready for one of four reasons, and a caller that has to guess which is
    /// a caller that will guess wrong.
    #[must_use]
    pub fn why(&self) -> String {
        match &self.readiness {
            Readiness::Ready => format!(
                "{} is ready: every dependency closed as done and nothing is declared against it",
                self.item.id
            ),
            Readiness::NotOpen { state } => format!(
                "{} is `{state}`, so there is nothing to dispatch: readiness is a question about \
                 open items",
                self.item.id
            ),
            Readiness::Blocked { reason } => {
                format!("{} is blocked: {reason}", self.item.id)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_plan::state::Size;

    fn item() -> WorkItem {
        WorkItem::new(
            ItemId::parse("item_0000000000000000000000000a")
                .unwrap_or_else(|error| panic!("the fixture should parse: {error}")),
            PlanId::parse("plan_0000000000000000000000000a")
                .unwrap_or_else(|error| panic!("the fixture should parse: {error}")),
            "one thing",
        )
        .with_creator(Creator::Plan)
    }

    #[test]
    fn tools_only_build_content_commands() {
        // The property the surface exists to hold, checked on the only two
        // commands it can construct rather than on the methods that happen to
        // exist today.
        for write in [Write::Create(item()), Write::Revise(item())] {
            let command = write.command();
            assert_eq!(
                command.operation(),
                crate::replen_plan::Operation::MutateContent,
                "{command:?} is not a content operation"
            );
            assert!(
                !command.trigger().is_transition(),
                "{command:?} moves an item between states"
            );
            assert_eq!(command.actor(), ACTOR);
        }
    }

    #[test]
    fn tools_the_actor_is_the_plan_agent() {
        assert_eq!(ACTOR, Role::Plan);
        assert!(ACTOR.may_mutate_content());
        assert!(!ACTOR.may_drive_transition());
    }

    #[test]
    fn tools_a_revision_carries_no_position_field() {
        // Compile-time, mostly: this test exists so that a field added to
        // `Revision` is a decision somebody makes here. If one of these lines
        // stops compiling, a position field arrived in the content type.
        let revision = Revision::new("a title")
            .with_max_attempts(4)
            .with_reserve(5);
        assert_eq!(revision.max_attempts, 4);
        assert_eq!(revision.budget_reserve, 5);
        assert_eq!(revision.roles, default_roles());
        let draft = Draft::of(
            PlanId::parse("plan_0000000000000000000000000a")
                .unwrap_or_else(|error| panic!("the fixture should parse: {error}")),
            Creator::User,
            revision,
        );
        assert_eq!(draft.creator, Creator::User);
        assert!(draft.id.is_none());
        let item = draft.into_item(item().id);
        assert_eq!(item.creator, Some(Creator::User));
        assert_eq!(
            item.size,
            Size::M,
            "the draft leaves the size to the estimate"
        );
        assert_eq!(item.state, ItemState::Open);
    }
}
