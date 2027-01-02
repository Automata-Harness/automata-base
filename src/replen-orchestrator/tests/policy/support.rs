//! Fixtures shared by the orchestrator tests.
//!
//! Every identifier is a literal, every path is relative and nothing here asks
//! the system anything: the tests are about a policy table, and a test that
//! measured the machine would be measuring the machine.
//!
//! # Why the fixtures drive the store
//!
//! An item in `in-review` is not an item whose `state` field was set to
//! `in-review`: it is an item that was started and reported, so it carries a
//! worktree, a branch, a commit and an attempt. Building the state by hand
//! would let a test pass on an item the store would never hold, which is
//! exactly the incoherence [`replen_base::replen_plan::validate`] exists to prevent. So every
//! fixture below walks the real commands through [`replen_base::replen_plan::Plan::apply`].
//!
//! The one exception is [`cyclic_plan`], and it is deliberate: a cycle cannot be
//! created through the store, because `apply` validates the plan it would
//! produce and a cycle is a validation failure. A cyclic plan therefore arrives
//! the only way one can arrive in practice - as a document a human wrote - so
//! the fixture reads one with [`replen_base::replen_plan::Plan::from_toml_str`], which parses
//! without validating.
//!
//! [`plan_holding`] is the second, and for the same kind of reason: the store
//! cannot leave an item holding a field its own coherence rules forbid in that
//! state, and the transition table's clear half can only be tested from an item
//! that holds what the transition clears.

use std::collections::BTreeSet;

use replen_base::replen_core::{ItemId, PlanId, WORKSPACE_MARKER};
use replen_base::replen_orchestrator::Field;
use replen_base::replen_plan::{
    BranchName, Close, Command, CommitSha, Creator, Effort, Finding, Gate, Glob, ItemChange,
    ItemState, KnownSkills, ModelCriterion, Plan, PlanName, Refusal, Size, SkillRef, Verdict,
    WorkItem, WorktreePath,
};

/// The return type every test uses, so a test reports the failure rather than
/// panicking on it.
pub type Fallible = Result<(), Box<dyn std::error::Error>>;

/// Parse a fixture, naming the text when it fails.
///
/// A test literal that does not parse is a broken test, not a finding about the
/// code under test, so it panics with the value rather than returning.
pub fn parse<T, E: core::fmt::Display>(result: Result<T, E>, what: &str) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("the fixture `{what}` should parse: {error}"),
    }
}

/// The plan every fixture works in.
pub fn plan_id() -> PlanId {
    parse(PlanId::parse("plan_0000000000000000000000000a"), "plan id")
}

/// A deterministic item identifier: `item_` and the number, zero padded.
pub fn item(n: u64) -> ItemId {
    let text = item_text(n);
    parse(ItemId::parse(&text), &text)
}

/// The textual form of [`item`], for a document that has to spell it.
pub fn item_text(n: u64) -> String {
    format!("item_{n:026}")
}

/// A scope glob that parses.
pub fn glob(text: &str) -> Glob {
    parse(Glob::parse(text), text)
}

/// A skill name that parses.
pub fn skill(text: &str) -> SkillRef {
    parse(SkillRef::parse(text), text)
}

/// A worktree path that parses.
pub fn worktree(text: &str) -> WorktreePath {
    parse(WorktreePath::parse(text), text)
}

/// A lane's worktree path under the marker: `worktrees/<name>`.
///
/// The lane directory is a workspace path, so a fixture names it by building it
/// from the marker rather than by spelling the directory again.
pub fn lane(name: &str) -> WorktreePath {
    worktree(&format!("{WORKSPACE_MARKER}/worktrees/{name}"))
}

/// A branch name that parses.
pub fn branch(text: &str) -> BranchName {
    parse(BranchName::parse(text), text)
}

/// A commit sha that parses.
pub fn sha(text: &str) -> CommitSha {
    parse(CommitSha::parse(text), text)
}

/// The catalog the fixtures resolve against.
pub fn catalog() -> KnownSkills {
    KnownSkills::new([skill("plan-schema"), skill("graph-validation")])
}

/// A well-formed implementation item: acceptance, scope, a criterion, a skill.
///
/// The creator is the plan: these fixtures are items the Plan agent wrote, which
/// is the only provenance that does not need the owner's answer to withdraw.
pub fn work(n: u64, title: &str) -> WorkItem {
    WorkItem::new(item(n), plan_id(), title)
        .with_creator(Creator::Plan)
        .with_acceptance(["cargo test -p replen-orchestrator --locked"])
        .with_scope([glob("crates/replen-orchestrator/**")])
        .with_criteria([ModelCriterion::Role])
        .with_skills([skill("plan-schema")])
        .with_size(Size::M)
        .with_effort(Effort::Medium)
}

/// An empty plan with a ceiling that fits a handful of items.
pub fn plan() -> Plan {
    Plan::new(plan_id(), parse(PlanName::parse("m6"), "m6"), 100)
}

/// Apply a command that must be accepted, or fail the test with the refusal.
pub fn accepted(
    plan: &mut Plan,
    command: Command,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) -> ItemChange {
    match plan.apply(command, skills) {
        Ok(change) => change,
        Err(refusal) => panic!("the command should have been accepted: {refusal}"),
    }
}

/// Apply a command that must be refused, or fail the test naming what happened.
pub fn refused(
    plan: &mut Plan,
    command: Command,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) -> Refusal {
    match plan.apply(command, skills) {
        Ok(change) => panic!("the command should have been refused: {change:?}"),
        Err(refusal) => refusal,
    }
}

/// One item, or a panic saying it is not in the plan.
pub fn item_of(plan: &Plan, id: ItemId) -> &WorkItem {
    let Some(item) = plan.get(id) else {
        panic!("{id} should be in the plan");
    };
    item
}

/// A blocking finding.
pub fn blocking(text: &str) -> Finding {
    parse(Finding::blocking(text), text)
}

/// Create one item and return its identifier.
pub fn create(plan: &mut Plan, item: WorkItem) -> ItemId {
    let id = item.id;
    accepted(
        plan,
        Command::Create {
            actor: replen_base::replen_plan::Role::Plan,
            item,
        },
        &catalog(),
    );
    id
}

/// Take the lane.
///
/// The fixtures build a re-dispatched item by starting, blocking and starting
/// again, which is what the coordinator does after it has resolved the
/// obstacle: `dispatch.py start --unblock` names the note it is lifting, and so
/// does this. An item with no note lifts nothing, which is the ordinary start.
pub fn start(plan: &mut Plan, id: ItemId) {
    let unblock = plan.get(id).and_then(|item| item.blocked_by.clone());
    accepted(
        plan,
        Command::Start {
            actor: replen_base::replen_plan::Role::Orchestrator,
            item: id,
            worktree: lane("A6.4"),
            branch: branch("replen/dev-A6.4"),
            unblock,
        },
        &catalog(),
    );
}

/// Freeze a commit.
pub fn report(plan: &mut Plan, id: ItemId, commit: &str) {
    accepted(
        plan,
        Command::Report {
            actor: replen_base::replen_plan::Role::Orchestrator,
            item: id,
            commit: sha(commit),
        },
        &catalog(),
    );
}

/// Record a passing verdict.
pub fn pass(plan: &mut Plan, id: ItemId) {
    accepted(
        plan,
        Command::Verdict {
            actor: replen_base::replen_plan::Role::Orchestrator,
            item: id,
            verdict: Verdict::Pass,
        },
        &catalog(),
    );
}

/// Land the reviewed commit.
pub fn merge(plan: &mut Plan, id: ItemId) {
    accepted(
        plan,
        Command::Merge {
            actor: replen_base::replen_plan::Role::Orchestrator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
}

/// Report a block, returning the item to `open` with a note.
pub fn block(plan: &mut Plan, id: ItemId, reason: &str) {
    accepted(
        plan,
        Command::Block {
            actor: replen_base::replen_plan::Role::Orchestrator,
            item: id,
            reason: String::from(reason),
        },
        &catalog(),
    );
}

/// Close an item as cancelled.
pub fn cancel(plan: &mut Plan, id: ItemId) {
    accepted(
        plan,
        Command::Close {
            actor: replen_base::replen_plan::Role::Human,
            item: id,
            close: Close::Cancelled,
        },
        &catalog(),
    );
}

/// A plan holding one item in `state`, reached through the store.
///
/// `passed` says whether an item in review carries a passing verdict, which is
/// what the merge row requires and what the verdict row is about.
/// Whether an item in review carries a passing verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictState {
    /// The item has a passing verdict.
    Passed,
    /// The item has no passing verdict.
    Missing,
}

pub fn plan_with(state: ItemState, verdict: VerdictState) -> (Plan, ItemId) {
    let mut plan = plan();
    let id = create(&mut plan, work(1, "the only item"));
    drive(&mut plan, id, state, verdict);
    (plan, id)
}

/// Walk one item from `open` to `state` with the store's own commands.
fn drive(plan: &mut Plan, id: ItemId, state: ItemState, verdict: VerdictState) {
    let passed = matches!(verdict, VerdictState::Passed);
    if state == ItemState::Open {
        return;
    }
    start(plan, id);
    if state == ItemState::InProgress {
        return;
    }
    report(plan, id, "abcdef0");
    if passed {
        pass(plan, id);
    }
    if state == ItemState::InReview {
        return;
    }
    if !passed {
        pass(plan, id);
    }
    merge(plan, id);
}

/// A plan whose one item is in `state` and holds every field in `held`.
///
/// [`plan_with`] reaches a state the way the store does, and that is what keeps
/// a test from passing on an item the store would never hold. It cannot reach
/// an item that still *carries* what a row about to run would clear: the
/// shortest path to a state is exactly the path that never wrote those fields,
/// and the store's coherence rules forbid several of the pairings anyway - a
/// verdict on an item in progress, a block note on one in review.
///
/// So this fixture reads a document, which is the one door that parses an item
/// without validating it, the same door [`cyclic_plan`] uses. The store is
/// still what is under test: the caller hands the row's command to
/// [`replen_base::replen_plan::Plan::apply`], which validates the item the command would
/// *produce*. The pre-item is the probe, and a claim that a transition clears a
/// field can only be probed from an item that holds it.
///
/// The lane and the commit the state requires are written whether or not `held`
/// names them, so the item the command produces still validates.
pub fn plan_holding(state: ItemState, held: &[Field]) -> (Plan, ItemId) {
    let id = item(1);
    let mut written: BTreeSet<Field> = held.iter().copied().collect();
    if state != ItemState::Open {
        written.insert(Field::Worktree);
        written.insert(Field::Branch);
        written.insert(Field::Attempts);
    }
    if state == ItemState::InReview {
        written.insert(Field::Commit);
    }

    // The order is fixed and the findings go last: an array of tables ends the
    // table it belongs to, so a scalar written after one would land in it.
    let mut position = String::new();
    for (field, line) in [
        (
            Field::Worktree,
            format!("worktree = \"{}\"\n", lane("A6.4")),
        ),
        (
            Field::Branch,
            format!("branch = \"{}\"\n", branch("replen/dev-A6.4")),
        ),
        (
            Field::BlockedBy,
            String::from("blocked_by = \"the dependency landed a different API\"\n"),
        ),
        (Field::Verdict, String::from("verdict = \"pass\"\n")),
        (Field::Commit, format!("commit = \"{}\"\n", sha("abcdef0"))),
        (Field::Attempts, String::from("attempts = 1\n")),
        (Field::Findings, String::new()),
    ] {
        if written.contains(&field) {
            position.push_str(&line);
        }
    }
    if written.contains(&Field::Findings) {
        position.push_str(
            "[[item.findings]]\n\
             blocking = true\n\
             text = \"the previous review asked for this\"\n",
        );
    }

    let document = format!(
        "version = \"1.0\"\n\
         id = \"{plan}\"\n\
         name = \"m6\"\n\
         budget_ceiling = 100\n\
         \n\
         [[item]]\n\
         id = \"{id}\"\n\
         plan = \"{plan}\"\n\
         creator = \"plan\"\n\
         title = \"the only item\"\n\
         acceptance = [\"cargo test -p replen-orchestrator --locked\"]\n\
         scope = [\"crates/replen-orchestrator/**\"]\n\
         model_criteria = [\"role\"]\n\
         skills = [\"plan-schema\"]\n\
         size = \"m\"\n\
         effort = \"medium\"\n\
         state = \"{state}\"\n\
         {position}",
        plan = plan_id(),
        id = item_text(1),
        state = state,
        position = position,
    );
    (
        parse(Plan::from_toml_str(&document), "a plan holding one item"),
        id,
    )
}

/// A plan whose one item has used its whole attempt ceiling and is open again.
///
/// Three starts and three blocks, which is what the ledger records: the ceiling
/// is content and the count is the orchestrator's, so the only way to reach it
/// is to use it. The item is open with a declared block as well, which is why
/// the ledger is checked before readiness: raising the ceiling is required
/// before any start can succeed, and reporting "waiting on a note" would send
/// the operator to fix the wrong thing.
pub fn plan_with_exhausted_attempts() -> (Plan, ItemId) {
    let mut plan = plan();
    let id = create(&mut plan, work(1, "the item that keeps stopping"));
    for _ in 0..3 {
        start(&mut plan, id);
        block(&mut plan, id, "waiting on a decision nobody made");
    }
    (plan, id)
}

/// A plan whose one item is in progress with its attempt ceiling used up.
///
/// Three starts and two blocks, then a third start: the item is back in
/// progress holding a lane, and its ledger has reached the ceiling, which is the
/// state a retry decision has to refuse.
pub fn plan_in_progress_with_exhausted_attempts() -> (Plan, ItemId) {
    let mut plan = plan();
    let id = create(&mut plan, work(1, "the item that keeps failing"));
    start(&mut plan, id);
    block(&mut plan, id, "the first attempt failed");
    start(&mut plan, id);
    block(&mut plan, id, "the second attempt failed");
    start(&mut plan, id);
    (plan, id)
}

/// A plan with two items where the second waits on the first.
pub fn plan_with_dependency() -> (Plan, ItemId, ItemId) {
    let mut plan = plan();
    let first = create(&mut plan, work(1, "the dependency"));
    let second = create(&mut plan, work(2, "the dependent").with_deps([first]));
    (plan, first, second)
}

/// A plan whose two items depend on each other.
///
/// Read from a document, because [`replen_base::replen_plan::Plan::apply`] validates the plan it
/// would produce and a cycle is a validation failure: a cyclic plan cannot be
/// built through the store, and a plan file a human wrote is the way one
/// arrives.
pub fn cyclic_plan() -> Plan {
    let document = format!(
        "version = \"1.0\"\n\
         id = \"plan_0000000000000000000000000a\"\n\
         name = \"m6\"\n\
         budget_ceiling = 100\n\
         \n\
         [[item]]\n\
         id = \"{one}\"\n\
         plan = \"plan_0000000000000000000000000a\"\n\
         title = \"the first half of a cycle\"\n\
         acceptance = [\"cargo test -p replen-orchestrator --locked\"]\n\
         scope = [\"crates/replen-orchestrator/**\"]\n\
         model_criteria = [\"role\"]\n\
         size = \"m\"\n\
         effort = \"medium\"\n\
         state = \"open\"\n\
         deps = [\"{two}\"]\n\
         \n\
         [[item]]\n\
         id = \"{two}\"\n\
         plan = \"plan_0000000000000000000000000a\"\n\
         title = \"the second half of a cycle\"\n\
         acceptance = [\"cargo test -p replen-orchestrator --locked\"]\n\
         scope = [\"crates/replen-orchestrator/**\"]\n\
         model_criteria = [\"role\"]\n\
         size = \"m\"\n\
         effort = \"medium\"\n\
         state = \"open\"\n\
         deps = [\"{one}\"]\n",
        one = item_text(1),
        two = item_text(2),
    );
    parse(Plan::from_toml_str(&document), "a cyclic plan document")
}

/// A plan with three independent items, so a wave has something to choose from.
pub fn plan_with_three() -> (Plan, Vec<ItemId>) {
    let mut plan = plan();
    let ids = (1..=3)
        .map(|n| create(&mut plan, work(n, "an independent item")))
        .collect();
    (plan, ids)
}
