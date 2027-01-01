//! The validator: every check, every violation, no first-only short circuit.
//!
//! A plan is a build graph, so it is validated like one. This module is what
//! stands between a plan (freshly built, or read back from a hand-edited file)
//! and the scheduler that would dispatch from it. `SPEC.md` section 4 puts plan
//! validation on rung 2: an algorithm, never a model.
//!
//! # Every violation, not the first
//!
//! A validator that stops at the first failure turns a plan agent's repair into
//! a guessing game: it fixes the acceptance list and is told about the cycle,
//! fixes the cycle and is told about the budget. So the checks accumulate into
//! [`Violations`] and the caller is handed the whole list. That is the property
//! `invalid_plan_lists_every_violation` pins down.
//!
//! # The order of the list
//!
//! Violations are sorted into [`Check::ALL`] order, which is the order
//! `INDEX.md` and the item name them: identity, dependencies, acceptance,
//! scope, roles, estimate, skills, routing, exclusive keys, budget, attempts,
//! coherence, supersession. The sort is stable, so two violations of one check
//! keep the order that check found them in - item id, then declaration order.
//!
//! # What "feasible" and "routable" mean here
//!
//! Two of the checks name a thing this crate cannot decide, and the boundary is
//! drawn deliberately:
//!
//! - **Budget feasible** means the declaration is coherent: no reserve is
//!   negative, the sum does not overflow, and the sum fits the plan's declared
//!   ceiling. Whether a reservation fits *at dispatch time*, and what happens
//!   when it does not, is the scheduler's (A6.8) and the budget crate's (P1.4).
//! - **Model criteria routable** means the request has a shape: at least one
//!   criterion on an implementation item, each drawn from the closed
//!   vocabulary. Which model satisfies them, and why, is `replen-routing`'s
//!   (P1.3).
//!
//! A plan that passes here is *well formed*. It is not yet *schedulable*, and
//! saying so is cheaper than pretending one crate decides both.

use core::fmt;
use std::collections::BTreeSet;

use crate::replen_core::ItemId;

use crate::replen_plan::item::{SkillRef, WorkItem};
use crate::replen_plan::plan::Plan;
use crate::replen_plan::state::{Effort, ItemState, Outcome, Role};

/// The answer to "does this skill exist".
///
/// A trait rather than a list, because the catalog belongs to `replen-skills`
/// (S5.1) and this crate must not take a dependency on it: the plan is
/// validated offline, in a test, without a filesystem. The catalog's three
/// discovery layers, its override rules and its conflicts are its own problem;
/// all the plan needs is one yes or no per name.
pub trait SkillCatalog {
    /// Whether a skill with this name resolves.
    fn resolves(&self, skill: &SkillRef) -> bool;
}

/// A catalog that knows a fixed set of names.
///
/// Enough for a plan built in memory, for a test, and for a workspace whose
/// skills are declared rather than discovered. The real catalog is S5.1's.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct KnownSkills(BTreeSet<SkillRef>);

impl KnownSkills {
    /// A catalog over the given names.
    #[must_use]
    pub fn new(skills: impl IntoIterator<Item = SkillRef>) -> Self {
        Self(skills.into_iter().collect())
    }

    /// A catalog that resolves nothing.
    #[must_use]
    pub const fn empty() -> Self {
        Self(BTreeSet::new())
    }

    /// Add a name.
    pub fn insert(&mut self, skill: SkillRef) {
        self.0.insert(skill);
    }
}

impl SkillCatalog for KnownSkills {
    fn resolves(&self, skill: &SkillRef) -> bool {
        self.0.contains(skill)
    }
}

/// Which rule a violation breaks.
///
/// Data, so the list can be sorted into the design's order and so a caller can
/// filter on it - `ai.todo.list` (A6.3) reports by check, not by message text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Check {
    /// The item belongs to this plan, and says what it is.
    Identity,
    /// Dependencies exist and form a DAG.
    Dependencies,
    /// The acceptance list is not empty and has no blank entry.
    Acceptance,
    /// An implementation item declares what it may touch.
    Scope,
    /// The item names the roles that work it.
    Roles,
    /// The effort is at or above the floor its size sets.
    Estimate,
    /// Every named skill resolves.
    Skills,
    /// An implementation item says what it needs from a model.
    Routing,
    /// No exclusive key is held twice in one wave.
    Exclusive,
    /// The reserves are non-negative and fit the ceiling.
    Budget,
    /// The attempt count fits its ceiling.
    Attempts,
    /// The fields agree with the state.
    Coherence,
    /// Supersession links point at something, and nothing is deleted.
    Supersession,
}

impl Check {
    /// Every check, in the order a reader expects them.
    pub const ALL: &'static [Self] = &[
        Self::Identity,
        Self::Dependencies,
        Self::Acceptance,
        Self::Scope,
        Self::Roles,
        Self::Estimate,
        Self::Skills,
        Self::Routing,
        Self::Exclusive,
        Self::Budget,
        Self::Attempts,
        Self::Coherence,
        Self::Supersession,
    ];

    /// The one-line name, as a plan report prints it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Dependencies => "dependencies",
            Self::Acceptance => "acceptance",
            Self::Scope => "scope",
            Self::Roles => "roles",
            Self::Estimate => "estimate",
            Self::Skills => "skills",
            Self::Routing => "routing",
            Self::Exclusive => "exclusive",
            Self::Budget => "budget",
            Self::Attempts => "attempts",
            Self::Coherence => "coherence",
            Self::Supersession => "supersession",
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One broken rule.
///
/// The `code` is the stable name a test and a report match on; the `detail` is
/// the sentence a human reads. Splitting them is what keeps a test from
/// breaking when the prose improves.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Violation {
    check: Check,
    item: Option<ItemId>,
    code: &'static str,
    detail: String,
}

impl Violation {
    const fn for_item(check: Check, item: &WorkItem, code: &'static str, detail: String) -> Self {
        Self {
            check,
            item: Some(item.id),
            code,
            detail,
        }
    }

    const fn for_plan(check: Check, code: &'static str, detail: String) -> Self {
        Self {
            check,
            item: None,
            code,
            detail,
        }
    }

    /// Which rule this breaks.
    #[must_use]
    pub const fn check(&self) -> Check {
        self.check
    }

    /// The item it is about, or `None` for a whole-plan violation.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        self.item
    }

    /// The stable code, such as `cycle` or `empty-acceptance`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code
    }

    /// The sentence a human reads.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.check)?;
        if let Some(item) = self.item {
            write!(f, "{item}: ")?;
        }
        write!(f, "{} ({})", self.detail, self.code)
    }
}

/// Every violation a plan has, sorted into [`Check`] order.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Violations(Vec<Violation>);

impl Violations {
    /// Whether the plan is well formed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many rules are broken.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Iterate in [`Check`] order.
    pub fn iter(&self) -> impl Iterator<Item = &Violation> {
        self.0.iter()
    }

    /// Whether a violation with this code is present.
    #[must_use]
    pub fn has_code(&self, code: &str) -> bool {
        self.0.iter().any(|violation| violation.code == code)
    }

    /// The codes, in order, which is what a test asserts on.
    #[must_use]
    pub fn codes(&self) -> Vec<&'static str> {
        self.0.iter().map(Violation::code).collect()
    }

    fn push(&mut self, violation: Violation) {
        self.0.push(violation);
    }

    /// Sort into [`Check`] order, keeping the order each check found.
    fn sort(&mut self) {
        self.0.sort_by_key(|violation| violation.check);
    }
}

impl fmt::Display for Violations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, violation) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Violations {}

impl<'a> IntoIterator for &'a Violations {
    type Item = &'a Violation;
    type IntoIter = std::slice::Iter<'a, Violation>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Validate a whole plan.
///
/// The one entry point. [`crate::replen_plan::Plan::apply`] calls it on the state a command
/// would produce and refuses the command if the answer is not empty, so a plan
/// that the store wrote is always a plan that passes here; and
/// [`crate::replen_plan::Plan::from_toml_str`] is followed by it in every caller that cares,
/// so a hand-edited file is refused before it schedules anything.
#[must_use]
pub fn validate(plan: &Plan, skills: &dyn SkillCatalog) -> Violations {
    let mut violations = Violations::default();
    let known = ids_including(plan);

    for item in plan.items() {
        identity(plan, item, &mut violations);
        dependencies(plan, item, &mut violations);
        acceptance(item, &mut violations);
        scope(item, &mut violations);
        roles(item, &mut violations);
        estimate(item, &mut violations);
        skills_of(item, skills, &mut violations);
        routing(item, &mut violations);
        budget(item, &mut violations);
        attempts(item, &mut violations);
        coherence(item, &mut violations);
        supersession(item, &known, &mut violations);
    }

    waves(plan, &mut violations);
    total_budget(plan, &mut violations);

    violations.sort();
    violations
}

/// The ids a supersession link may point at: every item in the plan, whether or
/// not it has been visited yet.
fn ids_including(plan: &Plan) -> BTreeSet<ItemId> {
    plan.items().map(|item| item.id).collect()
}

fn identity(plan: &Plan, item: &WorkItem, out: &mut Violations) {
    if item.plan != plan.id() {
        out.push(Violation::for_item(
            Check::Identity,
            item,
            "wrong-plan",
            format!(
                "the item says it belongs to {} but lives in {}",
                item.plan,
                plan.id()
            ),
        ));
    }
    if item.title.trim().is_empty() {
        out.push(Violation::for_item(
            Check::Identity,
            item,
            "empty-title",
            String::from("the item has no title"),
        ));
    }
    if item.creator.is_none() {
        out.push(Violation::for_item(
            Check::Identity,
            item,
            "no-creator",
            String::from(
                "the item does not say who created it, and there is no default: a plan-created \
                 item may be withdrawn without asking the owner and a user-created one may not",
            ),
        ));
    }
}

fn dependencies(plan: &Plan, item: &WorkItem, out: &mut Violations) {
    for dep in &item.deps {
        if *dep == item.id {
            out.push(Violation::for_item(
                Check::Dependencies,
                item,
                "self-dependency",
                format!("the item depends on itself ({dep})"),
            ));
        } else if plan.get(*dep).is_none() {
            out.push(Violation::for_item(
                Check::Dependencies,
                item,
                "missing-dependency",
                format!("it depends on {dep}, which is not in the plan"),
            ));
        }
    }
}

fn acceptance(item: &WorkItem, out: &mut Violations) {
    if item.acceptance.is_empty() {
        out.push(Violation::for_item(
            Check::Acceptance,
            item,
            "empty-acceptance",
            String::from("the acceptance list is empty: nothing would decide that it is done"),
        ));
        return;
    }
    for (index, command) in item.acceptance.iter().enumerate() {
        if command.trim().is_empty() {
            out.push(Violation::for_item(
                Check::Acceptance,
                item,
                "blank-acceptance",
                format!("acceptance entry {index} is blank"),
            ));
        }
    }
}

fn scope(item: &WorkItem, out: &mut Violations) {
    if item.is_implementation() && item.scope.is_empty() {
        out.push(Violation::for_item(
            Check::Scope,
            item,
            "empty-scope",
            String::from("an implementation item declares no scope glob"),
        ));
    }
}

/// An item names the roles that work it.
///
/// A document that omits `roles` gets the board's default pair, so this fires
/// only on an explicit empty list - which is an item nobody is scheduled for,
/// and therefore an item that would sit open forever without anything being
/// wrong with it in any other field.
fn roles(item: &WorkItem, out: &mut Violations) {
    if item.roles.is_empty() {
        out.push(Violation::for_item(
            Check::Roles,
            item,
            "no-roles",
            String::from("the item names no role, so nobody is scheduled to work it"),
        ));
    }
    // The kind decides who may take the lane, and this is the one kind that
    // cannot: an `audit` writes nothing, so scheduling it for the implementer
    // dispatches a lane whose only permitted change is none. It is a violation
    // rather than a warning because the lane would produce work nobody asked
    // for, which is how an audit turns into a rewrite.
    if !item.kind.may_write() && item.roles.contains(&Role::Implementer) {
        out.push(Violation::for_item(
            Check::Roles,
            item,
            "audit-is-not-an-implementation",
            format!(
                "an `{}` item writes nothing, so it cannot be scheduled for the implementer",
                item.kind
            ),
        ));
    }
}

fn estimate(item: &WorkItem, out: &mut Violations) {
    let floor = Effort::floor(item.size);
    if item.effort < floor {
        out.push(Violation::for_item(
            Check::Estimate,
            item,
            "effort-below-floor",
            format!(
                "effort `{}` is below the floor `{floor}` that size `{}` sets",
                item.effort, item.size
            ),
        ));
    }
}

fn skills_of(item: &WorkItem, skills: &dyn SkillCatalog, out: &mut Violations) {
    for skill in &item.skills {
        if !skills.resolves(skill) {
            out.push(Violation::for_item(
                Check::Skills,
                item,
                "unknown-skill",
                format!("skill `{skill}` does not resolve in the catalog"),
            ));
        }
    }
}

fn routing(item: &WorkItem, out: &mut Violations) {
    if item.is_implementation() && item.model_criteria.is_empty() {
        out.push(Violation::for_item(
            Check::Routing,
            item,
            "no-model-criteria",
            String::from("an implementation item names no model criterion"),
        ));
    }
}

fn budget(item: &WorkItem, out: &mut Violations) {
    if item.budget_reserve < 0 {
        out.push(Violation::for_item(
            Check::Budget,
            item,
            "negative-reserve",
            format!("the declared reserve {} is negative", item.budget_reserve),
        ));
    }
}

/// The whole-plan budget checks: the ceiling is a declaration on the plan, so
/// its sign and the sum against it are asked even of an empty plan.
fn total_budget(plan: &Plan, out: &mut Violations) {
    if plan.budget_ceiling() < 0 {
        out.push(Violation::for_plan(
            Check::Budget,
            "negative-ceiling",
            format!(
                "the plan's budget ceiling {} is negative",
                plan.budget_ceiling()
            ),
        ));
    }
    let mut total: i64 = 0;
    for item in plan.items() {
        if let Some(sum) = total.checked_add(item.budget_reserve) {
            total = sum;
        } else {
            out.push(Violation::for_plan(
                Check::Budget,
                "budget-overflow",
                String::from("the declared reserves do not fit in an i64"),
            ));
            return;
        }
    }
    if total > plan.budget_ceiling() {
        out.push(Violation::for_plan(
            Check::Budget,
            "budget-over-ceiling",
            format!(
                "the declared reserves total {total}, above the plan's ceiling {}",
                plan.budget_ceiling()
            ),
        ));
    }
}

fn attempts(item: &WorkItem, out: &mut Violations) {
    if item.max_attempts == 0 {
        out.push(Violation::for_item(
            Check::Attempts,
            item,
            "no-attempts-allowed",
            String::from("the attempt ceiling is zero, so the item could never start"),
        ));
    }
    if item.attempts > item.max_attempts {
        out.push(Violation::for_item(
            Check::Attempts,
            item,
            "attempts-over-ceiling",
            format!(
                "{} attempts are recorded against a ceiling of {}",
                item.attempts, item.max_attempts
            ),
        ));
    }
}

/// The field/state coherence rules.
///
/// This is the part of the validator that earns its keep. Each rule is a field
/// that a transition should have cleared and did not, so every violation here
/// names a transition bug rather than a modelling mistake - which is why they
/// are worth refusing a plan over rather than warning about.
fn coherence(item: &WorkItem, out: &mut Violations) {
    lane_coherence(item, out);
    outcome_coherence(item, out);
    verdict_coherence(item, out);
    progress_coherence(item, out);
    closing_coherence(item, out);
}

/// The lane a state may hold, and the worktree and branch that name it.
fn lane_coherence(item: &WorkItem, out: &mut Violations) {
    let state = item.state;

    if item.branch.is_some() != item.worktree.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "branch-without-lane",
            String::from("the branch and the worktree are set together or not at all"),
        ));
    }

    // The lane. An `open` item naming one is the case the brief calls out: the
    // worktree should have been released when the item reopened. An `in-review`
    // item keeps it, because a failing review sends the same implementer back to
    // the same directory, and a closed item has released it for good.
    let holds_lane = matches!(state, ItemState::InProgress | ItemState::InReview);
    if !holds_lane && item.worktree.is_some() {
        let code = match state {
            ItemState::Open => "open-naming-worktree",
            _ => "closed-naming-worktree",
        };
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            code,
            format!(
                "the item is `{state}` and still names a worktree, and only an in-progress or \
                 in-review item holds a lane"
            ),
        ));
    }
    if state == ItemState::InProgress && item.worktree.is_none() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "in-progress-without-worktree",
            String::from("an in-progress item holds no worktree"),
        ));
    }
}

/// The outcome a state may carry.
fn outcome_coherence(item: &WorkItem, out: &mut Violations) {
    let state = item.state;
    if state != ItemState::Closed && item.outcome.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "outcome-outside-closed",
            format!("a {state} item carries an outcome"),
        ));
    }
    if state == ItemState::Closed && item.outcome.is_none() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "closed-without-outcome",
            String::from("a closed item does not say how it closed"),
        ));
    }
}

/// The verdict and commit an item in review may carry.
fn verdict_coherence(item: &WorkItem, out: &mut Violations) {
    let state = item.state;
    if state != ItemState::InReview && item.verdict.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "verdict-outside-review",
            format!("a {state} item carries a verdict"),
        ));
    }

    if state == ItemState::InReview && item.commit.is_none() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "review-without-commit",
            String::from("an item in review does not name the commit under review"),
        ));
    }
    if !matches!(state, ItemState::InReview | ItemState::Closed) && item.commit.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "commit-outside-review",
            format!("a {state} item carries a reviewed commit"),
        ));
    }
}

/// The block note, findings and supersession link an item's state may carry.
fn progress_coherence(item: &WorkItem, out: &mut Violations) {
    let state = item.state;
    if state != ItemState::Open && item.blocked_by.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "blocked-by-outside-open",
            format!("a {state} item carries a block note"),
        ));
    }

    if state != ItemState::InProgress && !item.findings.is_empty() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "findings-outside-progress",
            format!("a {state} item carries findings, which belong to the rework they ask for"),
        ));
    }

    // A finding is an instruction, and an empty one reopens an item with
    // nothing to do. `Finding::new` refuses a blank text, but the fields are
    // public - they are data, and a plan export is a file a human edits - so a
    // struct literal or a deserialized document can reach an item without
    // passing the constructor. The rule is asked here as well, where every
    // write and every load passes, so the constructor is the early answer and
    // this is the total one.
    for (index, finding) in item.findings.iter().enumerate() {
        if finding.text.trim().is_empty() {
            out.push(Violation::for_item(
                Check::Coherence,
                item,
                "blank-finding",
                format!("finding {index} says nothing, so it asks for nothing"),
            ));
        }
    }

    if state != ItemState::Closed && item.superseded_by.is_some() {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "superseded-link-on-unclosed",
            format!("a {state} item names its replacement"),
        ));
    }
}

/// What a closed item says about where it landed.
fn closing_coherence(item: &WorkItem, out: &mut Violations) {
    let state = item.state;
    if item.merge_commit.is_some() && item.outcome != Some(Outcome::Done) {
        out.push(Violation::for_item(
            Check::Coherence,
            item,
            "merge-commit-outside-done",
            String::from("only an item that closed as done names a merge commit"),
        ));
    }

    // The outcome-dependent rules are asked only of a closed item. Asking them
    // of an open one would report the same defect twice: `outcome-outside-closed`
    // already says the outcome is in the wrong place, and adding "done without a
    // merge commit" to it would tell a reader to fix a field that should not be
    // there at all.
    if state != ItemState::Closed {
        return;
    }
    match item.outcome {
        Some(Outcome::Done) => {
            if item.commit.is_none() {
                out.push(Violation::for_item(
                    Check::Coherence,
                    item,
                    "done-without-commit",
                    String::from(
                        "an item that closed as done does not name the commit that was reviewed",
                    ),
                ));
            }
            if item.merge_commit.is_none() {
                out.push(Violation::for_item(
                    Check::Coherence,
                    item,
                    "done-without-merge-commit",
                    String::from("an item that closed as done does not name where it landed"),
                ));
            }
        }
        Some(Outcome::Superseded) => {
            if item.superseded_by.is_none() {
                out.push(Violation::for_item(
                    Check::Coherence,
                    item,
                    "superseded-without-link",
                    String::from("an item closed as superseded does not name its replacement"),
                ));
            }
        }
        Some(Outcome::Cancelled) | None => {}
    }
}

fn supersession(item: &WorkItem, known: &BTreeSet<ItemId>, out: &mut Violations) {
    let Some(replacement) = item.superseded_by else {
        return;
    };
    if replacement == item.id {
        out.push(Violation::for_item(
            Check::Supersession,
            item,
            "self-supersession",
            String::from("the item names itself as its replacement"),
        ));
    } else if !known.contains(&replacement) {
        out.push(Violation::for_item(
            Check::Supersession,
            item,
            "superseded-by-unknown",
            format!("it was replaced by {replacement}, which is not in the plan"),
        ));
    }
}

/// Wave-level checks: the dependency graph must order, and no exclusive key may
/// be held twice in one wave.
fn waves(plan: &Plan, out: &mut Violations) {
    let ordered = match plan.waves() {
        Ok(ordered) => ordered,
        Err(cycle) => {
            let path: Vec<String> = cycle.path.iter().map(ToString::to_string).collect();
            out.push(Violation::for_plan(
                Check::Dependencies,
                "cycle",
                format!("the plan has a dependency cycle: {}", path.join(" -> ")),
            ));
            return;
        }
    };

    for (index, wave) in ordered.iter().enumerate() {
        let mut holders: std::collections::BTreeMap<&str, ItemId> =
            std::collections::BTreeMap::new();
        for id in wave {
            let Some(item) = plan.get(*id) else {
                continue;
            };
            for key in &item.exclusive {
                match holders.get(key.as_str()) {
                    Some(previous) => out.push(Violation::for_item(
                        Check::Exclusive,
                        item,
                        "duplicate-exclusive-key",
                        format!("wave {index} holds `{key}` twice, here and on {previous}"),
                    )),
                    None => {
                        holders.insert(key.as_str(), *id);
                    }
                }
            }
        }
    }
}
