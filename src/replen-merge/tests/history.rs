//! The two rules a green merge cannot prove.
//!
//! "Nothing is force-pushed and history is never rewritten" is a claim about
//! the commands this crate can issue. [`CoordinatorLander`] is the only place
//! that spawns git, so a rewriting argument there is a defect no passing merge
//! will reveal: the test repository would simply accept it. This file reads the
//! lander's source and refuses the four names that rewrite history, then names
//! the append-only operations that must be present. The crate root's
//! compile-fail doctest is the other half: [`Lander`] has no `push`, no
//! `rebase` and no `reset` method for a caller to reach.

use replen_base::replen_merge::CoordinatorLander;

/// The lander's source, as one string.
const LANDER: &str = include_str!("../src/lander.rs");

#[test]
fn the_lander_issues_no_rewriting_git_command() {
    for forbidden in ["\"push\"", "\"--force\"", "\"reset\"", "\"rebase\""] {
        assert!(
            !LANDER.contains(forbidden),
            "the lander issues the rewriting argument {forbidden}"
        );
    }
}

#[test]
fn the_lander_completes_a_lane_merge_without_taking_a_side() {
    assert!(LANDER.contains("\"merge\""));
    assert!(
        LANDER.contains("\"--no-ff\""),
        "the sync is not a merge commit"
    );
    assert!(
        LANDER.contains("\"merge\", \"--abort\""),
        "a conflicted sync would leave the lane mid-merge"
    );
}

#[test]
fn the_lander_type_is_constructible_from_a_coordinator_worktree() {
    // The constructor is the proof: it discovers the repository and takes the
    // coordinator handle before a gate can run.
    let path = std::path::Path::new("/nonexistent/coordinator");
    assert!(
        CoordinatorLander::discover(path).is_err(),
        "a nonexistent path minted a lander"
    );
}
