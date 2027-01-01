//! Fixtures shared by the plan tests.
//!
//! Every identifier is a literal, every clock is absent and every path is
//! relative, so these tests say the same thing on every machine. Nothing here
//! reads a file, opens a socket or asks the system what time it is.
//!
//! # Why the helpers exist
//!
//! The workspace warns on `unwrap` and `expect`, and the offline gate runs
//! clippy with `-D warnings`, so a test that unwraps is a test that fails the
//! gate. The house rule is `?` for a `Result` and a panic that names the value
//! for a fixture, which is what [`parse`] and the domain helpers below do: a
//! malformed literal in this file is a bug in the test, and it should say so
//! with the text it could not parse.

use replen_base::replen_core::{ItemId, PlanId, WORKSPACE_MARKER};
use replen_base::replen_plan::{
    Board, BranchName, Command, CommitSha, Creator, Draft, Effort, ExclusiveKey, Glob, ItemChange,
    KnownSkills, ModelCriterion, Plan, PlanName, Refusal, Revision, Size, SkillCatalog, SkillRef,
    Tools, Violations, WorkItem, WorktreePath,
};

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

/// The plan every test works in.
pub fn plan_id() -> PlanId {
    parse(PlanId::parse("plan_0000000000000000000000000a"), "plan id")
}

/// A deterministic item identifier: `item_` and the number, zero padded.
pub fn item(n: u64) -> ItemId {
    let text = id_text(n);
    parse(ItemId::parse(&text), &text)
}

/// The textual form of [`item`], for a document that has to spell it.
pub fn id_text(n: u64) -> String {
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

/// An exclusive key that parses.
pub fn exclusive(text: &str) -> ExclusiveKey {
    parse(ExclusiveKey::parse(text), text)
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
///
/// Two names, because a plan that needs more than two skills is not what these
/// tests are about, and a catalog with everything in it would hide a typo.
pub fn catalog() -> KnownSkills {
    KnownSkills::new([skill("plan-schema"), skill("graph-validation")])
}

/// A well-formed implementation item: acceptance, scope, a criterion, a skill.
pub fn work(n: u64, title: &str) -> WorkItem {
    WorkItem::new(item(n), plan_id(), title)
        .with_creator(Creator::Plan)
        .with_acceptance(["cargo test -p replen-plan --locked"])
        .with_scope([glob("crates/replen-plan/**")])
        .with_criteria([ModelCriterion::Role])
        .with_skills([skill("plan-schema")])
        .with_size(Size::M)
        .with_effort(Effort::Medium)
}

/// The same item as a revision, for a tool that takes content and nothing else.
pub fn revision(n: u64, title: &str) -> Revision {
    Revision::of(&work(n, title))
}

/// A draft that would be accepted: content from [`work`], creator from the plan.
///
/// The identifier is fixed, so a test can name the item it just created without
/// depending on a minted value: the surface mints from the clock, and a test that
/// read the clock back would say something different on every run.
pub fn draft(n: u64, title: &str) -> Draft {
    Draft::of(plan_id(), Creator::Plan, revision(n, title)).with_id(item(n))
}

/// A board holding the fixture plan, which is what [`Tools`] works over.
pub fn board() -> Board {
    let plan = plan();
    let mut board = Board::new();
    board.insert(plan.id(), plan);
    board
}

/// The Plan agent's surface over a board, with the fixture catalog.
pub fn tools<'a>(board: &'a mut Board, skills: &'a dyn SkillCatalog) -> Tools<'a> {
    Tools::new(board, skills)
}

/// An empty plan with a ceiling that fits a handful of items.
pub fn plan() -> Plan {
    Plan::new(plan_id(), parse(PlanName::parse("m6"), "m6"), 100)
}

/// Apply a command that must be accepted, or fail the test with the refusal.
pub fn accepted(plan: &mut Plan, command: Command, skills: &dyn SkillCatalog) -> ItemChange {
    match plan.apply(command, skills) {
        Ok(change) => change,
        Err(refusal) => panic!("the command should have been accepted: {refusal}"),
    }
}

/// Apply a command that must be refused, or fail the test naming what happened.
pub fn refused(plan: &mut Plan, command: Command, skills: &dyn SkillCatalog) -> Refusal {
    match plan.apply(command, skills) {
        Ok(change) => panic!("the command should have been refused: {change:?}"),
        Err(refusal) => refusal,
    }
}

/// The violations a refusal carries, or a panic saying it carried none.
pub fn violations_of(refusal: &Refusal) -> &Violations {
    refusal
        .violations()
        .unwrap_or_else(|| panic!("expected a violation list, got {refusal}"))
}

/// One item, or a panic saying it is not in the plan.
pub fn item_of(plan: &Plan, id: ItemId) -> &WorkItem {
    plan.get(id)
        .unwrap_or_else(|| panic!("{id} should be in the plan"))
}

/// A plan document, with the given `[[item]]` blocks after the header.
///
/// The header is the same in every test so a failure is about the item, not
/// about the wrapper.
pub fn document(items: &str) -> String {
    format!(
        "version = \"1.0\"\n\
         id = \"plan_0000000000000000000000000a\"\n\
         name = \"m6\"\n\
         budget_ceiling = 100\n\
         \n\
         {items}"
    )
}

/// One `[[item]]` block in state `open`.
pub fn block(n: u64, extra: &str) -> String {
    block_in(n, "open", extra)
}

/// One `[[item]]` block in a named state.
///
/// `extra` is appended after the fields every item needs, so a test states only
/// the one thing it is about: `block(1, "outcome = \"done\"")`. The state is a
/// parameter rather than a default, because TOML refuses a duplicate key and a
/// test that had to restate the state would be a test that could not parse.
pub fn block_in(n: u64, state: &str, extra: &str) -> String {
    format!(
        "[[item]]\n\
         id = \"item_{n:026}\"\n\
         plan = \"plan_0000000000000000000000000a\"\n\
         creator = \"plan\"\n\
         title = \"item {n}\"\n\
         acceptance = [\"cargo test -p replen-plan --locked\"]\n\
         scope = [\"crates/replen-plan/**\"]\n\
         model_criteria = [\"role\"]\n\
         size = \"m\"\n\
         effort = \"medium\"\n\
         state = \"{state}\"\n\
         {extra}\n"
    )
}

/// Load a document, failing the test if it does not parse.
///
/// Parsing is expected to succeed in every coherence test: the document is valid
/// TOML for the schema, and the defect is a field that disagrees with the state,
/// which is [`replen_base::replen_plan::validate`]'s to find rather than the parser's.
pub fn load(items: &str) -> Plan {
    match Plan::from_toml_str(&document(items)) {
        Ok(plan) => plan,
        Err(error) => panic!("the document should parse: {error}"),
    }
}
