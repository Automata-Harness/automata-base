//! The brief is derived from the one item read, never parsed from the item again.
//!
//! `Brief::from_task` is the dispatcher's seam: the item file is read once into
//! a `Task`, and the delegate's brief copies that task's text, scope,
//! acceptance and skills. A second reader of the same item - one that rebuilds
//! the brief from the prose, or that keeps only the paths of one language -
//! produces a brief whose scope is not the loop's, and the implementer then
//! reports against a contract the reviewer never received.
//!
//! The item below is written with its scope as a block list, which the board's
//! parser accepts and an inline-only reader drops entirely. It also spans both
//! languages of this dispatcher, so a reader that kept only Rust paths would
//! drop the Python entry. The test supplies the entries as the one read already
//! parsed them and asserts that both the task and the brief carry all of them,
//! and that the rendered brief lists every one. Drop an entry in `from_task`,
//! in the struct, or in `render`, and this test reddens.

use std::error::Error;

use replen_base::replen_delegates::{Brief, BriefError};
use replen_base::replen_roles::Task;

const ITEM: &str = "\
---
id: A6.6b
title: One item read builds the task and the brief
scope:
  - scripts/coord/brief.py
  - crates/replen-delegates/src/**
  - crates/replen-delegates/tests/**
exclusive: []
skills: [agent-loop]
evidence:
  - cmd: cargo test -p replen-delegates --locked
  - cmd: python3 scripts/coord/dispatch.py validate
---

# A6.6b - One item read builds the task and the brief

## Work

- One item read yields both the `Task` and the `Brief`.
";

/// The dispatcher's one read, reduced to what this crate can hold.
///
/// The front matter has already been parsed into these lists; the value is the
/// `Task` that one read yields. The scope is deliberately not restated in the
/// item's prose, so a brief that reads the text again has no scope to find.
fn read_item() -> Task {
    Task::new("A6.6b", ITEM)
        .with_scope([
            "scripts/coord/brief.py",
            "crates/replen-delegates/src/**",
            "crates/replen-delegates/tests/**",
        ])
        .with_acceptance([
            "cargo test -p replen-delegates --locked",
            "python3 scripts/coord/dispatch.py validate",
        ])
        .with_skills(["agent-loop"])
}

#[test]
fn brief_from_task_carries_the_one_item_read() -> Result<(), Box<dyn Error>> {
    let task = read_item();
    let brief = Brief::from_task(&task)?;

    // The two sides: the loop's task and the delegate's brief.
    assert_eq!(brief.task(), task.text(), "the brief carries another task");
    assert_eq!(brief.scope(), task.scope(), "the scope lists disagree");
    assert_eq!(
        brief.acceptance(),
        task.acceptance(),
        "the acceptance lists disagree"
    );
    assert_eq!(brief.skills(), task.skills(), "the skill lists disagree");

    assert_eq!(
        brief.scope().len(),
        3,
        "a reader dropped a scope entry before the brief: {:?}",
        brief.scope()
    );
    assert!(
        brief
            .scope()
            .iter()
            .any(|entry| entry == "scripts/coord/brief.py"),
        "the brief dropped the entry outside the delegate crate: {:?}",
        brief.scope()
    );

    // And the rendered brief, which is what the child actually receives.
    let text = brief.render()?;
    assert!(text.contains("## Skills\n"));
    for entry in task.scope() {
        assert!(
            text.contains(&format!("- {entry}\n")),
            "the rendered brief dropped the scope entry {entry}"
        );
    }
    for entry in task.acceptance() {
        assert!(
            text.contains(&format!("- {entry}\n")),
            "the rendered brief dropped the acceptance line {entry}"
        );
    }
    for entry in task.skills() {
        assert!(
            text.contains(&format!("- {entry}\n")),
            "the rendered brief dropped the skill {entry}"
        );
    }
    Ok(())
}

#[test]
fn brief_from_task_refuses_an_empty_item() {
    let task = Task::new("A6.6b", " \n\t");
    assert!(
        matches!(Brief::from_task(&task), Err(BriefError::EmptyTask)),
        "an empty item text produced a brief"
    );
}

#[test]
fn brief_refuses_an_empty_skill() -> Result<(), Box<dyn Error>> {
    let brief = Brief::new("a task with one empty skill entry")?.with_skills(["   "]);
    match brief.render() {
        Err(BriefError::EmptyEntry { section }) => assert_eq!(section, "Skills"),
        other => return Err(format!("unexpected brief result: {other:?}").into()),
    }
    Ok(())
}
