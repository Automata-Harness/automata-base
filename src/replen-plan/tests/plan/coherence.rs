//! The field/state coherence rules: every combination the board forbids.
//!
//! These are the tests that matter. A store that lets an `open` item carry an
//! `outcome` will produce a board that lies, and the lie is expensive: the
//! scheduler reads readiness from these fields, and a field a transition forgot
//! to clear is indistinguishable from a fact somebody wrote on purpose.
//!
//! So every one of them is a validation failure, and every test here is the
//! same shape: a document that parses cleanly, one field set against its state,
//! and the stable code that names the disagreement.

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_plan::{ItemState, Plan, validate::Check};

use crate::support::{block, block_in, catalog, document, id_text, load, parse};

/// Assert that one document fails validation with one code, and that the
/// violation is the coherence check.
fn assert_incoherent(state: &str, extra: &str, code: &str) {
    let plan = load(&block_in(1, state, extra));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code(code),
        "expected `{code}`, got {violations}"
    );
    let Some(violation) = violations.iter().find(|violation| violation.code() == code) else {
        panic!("`{code}` vanished from {violations}");
    };
    assert_eq!(
        violation.check(),
        Check::Coherence,
        "`{code}` is reported by the wrong check: {violation}"
    );
}

#[test]
fn outcome_on_an_open_item_is_rejected() {
    assert_incoherent("open", "outcome = \"done\"", "outcome-outside-closed");
}

#[test]
fn outcome_on_an_in_progress_item_is_rejected() {
    assert_incoherent(
        "in-progress",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/x\"\n\
             branch = \"ai/dev-x\"\n\
             outcome = \"cancelled\""
        ),
        "outcome-outside-closed",
    );
}

#[test]
fn outcome_on_an_item_in_review_is_rejected() {
    assert_incoherent(
        "in-review",
        "commit = \"abcdef0\"\n\
         outcome = \"done\"",
        "outcome-outside-closed",
    );
}

#[test]
fn verdict_outside_review_is_rejected() {
    assert_incoherent("open", "verdict = \"pass\"", "verdict-outside-review");
}

#[test]
fn verdict_on_a_closed_item_is_rejected() {
    // A verdict on a closed item is the same stale field: the merge should have
    // cleared it, and leaving it says a review is pending on finished work.
    assert_incoherent(
        "closed",
        "outcome = \"cancelled\"\n\
         verdict = \"pass\"",
        "verdict-outside-review",
    );
}

#[test]
fn review_without_a_commit_is_rejected() {
    assert_incoherent("in-review", "", "review-without-commit");
}

#[test]
fn in_progress_without_a_worktree_is_rejected() {
    assert_incoherent("in-progress", "", "in-progress-without-worktree");
}

#[test]
fn open_naming_a_worktree_is_rejected() {
    assert_incoherent(
        "open",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
             branch = \"ai/dev-A6.2\""
        ),
        "open-naming-worktree",
    );
}

#[test]
fn closed_naming_a_worktree_is_rejected() {
    assert_incoherent(
        "closed",
        &format!(
            "outcome = \"cancelled\"\n\
             worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
             branch = \"ai/dev-A6.2\""
        ),
        "closed-naming-worktree",
    );
}

#[test]
fn a_branch_without_a_worktree_is_rejected() {
    // The two are set together or not at all: a branch with no lane names a
    // worktree nobody holds.
    assert_incoherent(
        "in-progress",
        &format!("worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\""),
        "branch-without-lane",
    );
}

#[test]
fn a_worktree_without_a_branch_is_rejected() {
    assert_incoherent(
        "in-progress",
        "branch = \"ai/dev-A6.2\"",
        "branch-without-lane",
    );
}

#[test]
fn closed_without_an_outcome_is_rejected() {
    assert_incoherent("closed", "", "closed-without-outcome");
}

#[test]
fn blocked_by_outside_open_is_rejected() {
    assert_incoherent(
        "in-progress",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
         branch = \"ai/dev-A6.2\"\n\
         blocked_by = \"waiting on a decision\""
        ),
        "blocked-by-outside-open",
    );
}

#[test]
fn findings_outside_progress_are_rejected() {
    // Findings are the rework an item is in the middle of. On an open item they
    // are a request nobody has picked up, and on an item in review they are the
    // review that has not happened yet.
    assert_incoherent(
        "open",
        "findings = [{ blocking = true, text = \"the gate was red\" }]",
        "findings-outside-progress",
    );
}

#[test]
fn a_blank_finding_is_rejected_however_it_arrived() {
    // `Finding::new` refuses a blank text, but the fields are public - they are
    // data, and a plan export is a file a human edits - so a struct literal or
    // a document reaches an item without passing the constructor. A blocking
    // finding with no text reopens an item with an empty instruction, which is
    // a lane dispatched to do nothing. The rule is asked by validation as well,
    // so the constructor is the early answer and this is the total one.
    assert_incoherent(
        "in-progress",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
             branch = \"ai/dev-A6.2\"\n\
             findings = [{{ blocking = true, text = \"   \" }}]"
        ),
        "blank-finding",
    );
}

#[test]
fn a_commit_outside_review_is_rejected() {
    assert_incoherent("open", "commit = \"abcdef0\"", "commit-outside-review");
}

#[test]
fn a_commit_on_an_in_progress_item_is_rejected() {
    assert_incoherent(
        "in-progress",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
         branch = \"ai/dev-A6.2\"\n\
         commit = \"abcdef0\""
        ),
        "commit-outside-review",
    );
}

#[test]
fn a_superseded_link_on_an_unclosed_item_is_rejected() {
    // The link is what supersession leaves behind, so it exists only on the
    // closed item. On an open one it says a replacement exists while the item
    // is still schedulable, which is two contradictory facts at once.
    assert_incoherent(
        "open",
        &format!("superseded_by = \"{}\"", id_text(2)),
        "superseded-link-on-unclosed",
    );
}

#[test]
fn done_without_a_commit_is_rejected() {
    assert_incoherent("closed", "outcome = \"done\"", "done-without-commit");
}

#[test]
fn done_without_a_merge_commit_is_rejected() {
    assert_incoherent(
        "closed",
        "outcome = \"done\"\n\
         commit = \"abcdef0\"",
        "done-without-merge-commit",
    );
}

#[test]
fn a_merge_commit_outside_done_is_rejected() {
    assert_incoherent(
        "closed",
        "outcome = \"cancelled\"\n\
         merge_commit = \"abcdef0\"",
        "merge-commit-outside-done",
    );
}

#[test]
fn superseded_without_a_link_is_rejected() {
    assert_incoherent(
        "closed",
        "outcome = \"superseded\"",
        "superseded-without-link",
    );
}

#[test]
fn a_coherent_closed_item_passes() {
    // The control for this file: an item that closed as done names the commit
    // that was reviewed and the commit it landed in, and holds no lane.
    let plan = load(&block_in(
        1,
        "closed",
        "outcome = \"done\"\n\
         commit = \"abcdef0\"\n\
         merge_commit = \"abcdef1\"",
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.is_empty(),
        "expected a clean plan, got {violations}"
    );
}

#[test]
fn a_coherent_item_in_progress_passes() {
    let plan = load(&block_in(
        1,
        "in-progress",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
         branch = \"ai/dev-A6.2\"\n\
         attempts = 1\n\
         findings = [{{ blocking = true, text = \"the gate was red\" }}]"
        ),
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.is_empty(),
        "expected a clean plan, got {violations}"
    );
}

#[test]
fn a_coherent_item_in_review_passes_and_keeps_its_lane() {
    // The lane outlives the report: a failing review sends the same implementer
    // back to the same directory, so an item in review still names it.
    let plan = load(&block_in(
        1,
        "in-review",
        &format!(
            "worktree = \"{WORKSPACE_MARKER}/worktrees/A6.2\"\n\
         branch = \"ai/dev-A6.2\"\n\
         commit = \"abcdef0\""
        ),
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.is_empty(),
        "expected a clean plan, got {violations}"
    );
}

#[test]
fn a_coherent_open_item_passes() {
    // The other control: the default block is an open item with no lane, and it
    // must be clean or every refusal above is unreadable.
    let plan = load(&block(1, ""));
    let violations = plan.validate(&catalog());
    assert!(
        violations.is_empty(),
        "expected a clean plan, got {violations}"
    );
}

#[test]
fn an_incoherent_document_is_refused_by_the_parser_or_the_validator() {
    // A hand-edited file is refused at one of two places, and both are
    // acceptable: a bad shape (a state outside the four) cannot be read at all,
    // and a bad combination is read and then refused. What is not acceptable is
    // a file that becomes a plan.
    let bad_state: Result<Plan, _> = Plan::from_toml_str(&document(&block_in(1, "ready", "")));
    assert!(
        bad_state.is_err(),
        "a fifth state should not parse: {bad_state:?}"
    );

    let stale = load(&block(1, "outcome = \"done\""));
    assert!(!stale.validate(&catalog()).is_empty());
}

#[test]
fn the_four_states_are_the_only_states_a_document_may_name() {
    for state in ItemState::ALL {
        // Every real state parses; the block is otherwise coherent only for the
        // ones the fields can satisfy, so this test asserts on the parse.
        let text = document(&block_in(1, state.as_str(), ""));
        assert!(
            Plan::from_toml_str(&text).is_ok(),
            "`{state}` should parse as a state"
        );
    }
    let fifth = document(&block_in(1, "ready", ""));
    assert!(Plan::from_toml_str(&fifth).is_err());
    assert_eq!(parse::<usize, core::fmt::Error>(Ok(4), "four"), 4);
}
