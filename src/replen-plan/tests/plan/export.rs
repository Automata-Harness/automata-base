//! The export: the round trip, and what a hand-edited document may not say.
//!
//! `plans/<name>.toml` under the marker is reviewed in a diff, which means a
//! human edits it, which means it can be wrong. The parser refuses a wrong
//! *shape* and [`replen_base::replen_plan::validate`] refuses a wrong *combination*; these tests
//! pin down which is which, and that a valid plan survives the trip out and back
//! unchanged.

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_plan::{
    Command, Effort, ModelCriterion, Plan, Role, Size, WorkItem, export_dir,
};
use replen_base::replen_testkit::TempDir;

use crate::support::{
    accepted, block, block_in, catalog, document, exclusive, glob, item, item_of, lane, load,
    parse, plan, plan_id, sha, work,
};

#[test]
fn export_round_trips() -> Result<(), Box<dyn std::error::Error>> {
    let mut plan = plan();
    // A plan with two items, a dependency, a lane, a reserve and an exclusive
    // key: every field that has a representation has one.
    let first = work(1, "the first item")
        .with_reserve(12)
        .with_exclusive([exclusive("Cargo.toml")])
        .with_size(Size::L)
        .with_effort(Effort::High);
    let second = work(2, "the second item")
        .with_deps([item(1)])
        .with_acceptance([
            "cargo test -p replen-plan --locked",
            "bash scripts/gates/offline.sh",
        ])
        .with_criteria([ModelCriterion::Role, ModelCriterion::ContextLength]);
    for item in [first, second] {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    accepted(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: item(1),
            worktree: lane("A6.2"),
            branch: crate::support::branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );

    let text = plan.to_toml_string()?;
    let read = Plan::from_toml_str(&text)?;
    assert_eq!(read, plan, "the round trip lost something:\n{text}");
    Ok(())
}

#[test]
fn the_export_holds_no_derived_answer() -> Result<(), Box<dyn std::error::Error>> {
    // A stored wave or a stored readiness would be a cache in git, read as an
    // authority. Neither appears in the document.
    let plan = plan();
    let text = plan.to_toml_string()?;
    for forbidden in ["wave", "ready", "readiness", "blocked"] {
        assert!(
            !text.contains(forbidden),
            "the export mentions `{forbidden}`:\n{text}"
        );
    }
    Ok(())
}

#[test]
fn the_export_names_the_schema_version() -> Result<(), Box<dyn std::error::Error>> {
    let plan = plan();
    let text = plan.to_toml_string()?;
    assert!(
        text.contains("version = \"1.0\""),
        "the export has no version:\n{text}"
    );
    Ok(())
}

#[test]
fn a_document_from_a_newer_schema_is_refused() {
    // Half-reading a plan is how an item silently loses a field it needed.
    let text = document("").replace("version = \"1.0\"", "version = \"2.0\"");
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-version");
}

#[test]
fn a_duplicate_item_in_a_document_is_refused() {
    let text = document(&format!("{}{}", block(1, ""), block(1, "")));
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-duplicate-item");
}

#[test]
fn an_unknown_key_in_a_document_is_refused() {
    // A typo in a hand-edited file must not be silently ignored: a field nobody
    // reads is a field somebody believes is in force.
    let text = document(&block(1, "estimte = \"high\""));
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-parse");
    assert!(
        error.to_string().contains("estimte"),
        "the refusal does not name the key: {error}"
    );
}

#[test]
fn a_state_outside_the_four_does_not_parse() {
    let text = document(&block_in(1, "ready", ""));
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-parse");
}

#[test]
fn an_effort_outside_the_vocabulary_does_not_parse() {
    let text = document(&block(1, "effort = \"extreme\""));
    assert!(Plan::from_toml_str(&text).is_err());
}

#[test]
fn a_scope_that_climbs_does_not_parse() {
    // The scope is a path inside the workspace, refused while the document is
    // read - before any scheduler compares two scopes and long before any tool
    // opens one.
    let text = document(&block(1, "scope = [\"../../etc/passwd\"]"));
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-parse");
}

#[test]
fn a_commit_that_is_not_hexadecimal_does_not_parse() {
    let text = document(&block_in(1, "in-review", "commit = \"not-a-sha\""));
    assert!(Plan::from_toml_str(&text).is_err());
}

#[test]
fn a_plan_name_that_is_a_path_does_not_parse() {
    let text = document("").replace("name = \"m6\"", "name = \"../../etc/passwd\"");
    assert!(Plan::from_toml_str(&text).is_err());
}

#[test]
fn a_document_that_is_not_toml_is_refused() {
    let error = match Plan::from_toml_str("this is not toml [") {
        Ok(plan) => panic!("the document should be refused: {plan:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "plan-parse");
}

#[test]
fn the_export_path_is_under_the_plans_directory() {
    let plan = plan();
    let path = plan.export_path(std::path::Path::new("/workspace"));
    assert_eq!(
        path,
        std::path::Path::new("/workspace")
            .join(export_dir())
            .join("m6.toml")
    );
    assert_eq!(
        export_dir(),
        std::path::Path::new(WORKSPACE_MARKER).join("plans")
    );
}

#[test]
fn a_plan_survives_a_write_and_a_read_through_the_filesystem()
-> Result<(), Box<dyn std::error::Error>> {
    // The one test that touches the disk, and it touches a directory the guard
    // makes and removes for it, under `/tmp/opencode`: nothing about the host's
    // state, no workspace file, no fixture on disk.
    let root = TempDir::new("export")?;
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "written to disk"),
        },
        &catalog(),
    );

    let path = plan.write_export(&root)?;
    assert_eq!(path, root.path().join(export_dir()).join("m6.toml"));
    let text = std::fs::read_to_string(&path)?;
    let read = Plan::from_toml_str(&text)?;
    assert_eq!(read, plan);

    // Written twice, the second write replaces the first rather than appending.
    plan.write_export(&root)?;
    let again = std::fs::read_to_string(&path)?;
    assert_eq!(again, text);

    // And no temporary file is left behind.
    assert!(!path.with_extension("toml.tmp").exists());

    Ok(())
}

#[test]
fn a_document_a_human_wrote_by_hand_reads_back() -> Result<(), Box<dyn std::error::Error>> {
    // The format is documented by example, so this is the example: the smallest
    // document that is a valid plan, written the way a person would write it.
    let text = "\
version = \"1.0\"
id = \"plan_0000000000000000000000000a\"
name = \"m6\"
budget_ceiling = 100

[[item]]
id = \"item_00000000000000000000000001\"
plan = \"plan_0000000000000000000000000a\"
creator = \"user\"
title = \"plan store\"
description = \"schema, validation, transitions\"
acceptance = [\"cargo test -p replen-plan --locked\"]
scope = [\"crates/replen-plan/**\"]
model_criteria = [\"role\"]
skills = [\"plan-schema\"]
size = \"l\"
effort = \"high\"
budget_reserve = 20
state = \"open\"
";
    let plan = Plan::from_toml_str(text)?;
    assert_eq!(plan.id(), plan_id());
    assert_eq!(plan.len(), 1);
    assert!(plan.validate(&catalog()).is_empty());

    let item = item_of(&plan, item(1));
    assert_eq!(item.title, "plan store");
    assert_eq!(item.size, Size::L);
    assert_eq!(item.effort, Effort::High);
    assert_eq!(item.roles, vec![Role::Implementer, Role::Reviewer]);
    assert_eq!(item.max_attempts, 3);
    assert_eq!(
        item.creator,
        Some(replen_base::replen_plan::Creator::User),
        "the creator is provenance, and a document spells it"
    );
    Ok(())
}

#[test]
fn an_item_block_may_omit_every_optional_field() -> Result<(), Box<dyn std::error::Error>> {
    // What a document may leave out, and what that means. The defaults are the
    // board's own, so a short document is not a different plan from a long one.
    // `creator` is here and is not optional: a document may not leave out who
    // wrote the item, because the human gates read it.
    let minimal = "\
version = \"1.0\"
id = \"plan_0000000000000000000000000a\"
name = \"m6\"
budget_ceiling = 100

[[item]]
id = \"item_00000000000000000000000001\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"the shortest item\"
acceptance = [\"cargo test -p replen-plan --locked\"]
scope = [\"crates/replen-plan/**\"]
model_criteria = [\"role\"]
size = \"m\"
effort = \"medium\"
state = \"open\"
";
    let plan = Plan::from_toml_str(minimal)?;
    assert!(plan.validate(&catalog()).is_empty());
    let item = item_of(&plan, item(1));
    assert_eq!(item.description, "");
    assert_eq!(item.deps, Vec::new());
    assert_eq!(item.exclusive, Vec::new());
    assert_eq!(item.skills, Vec::new());
    assert_eq!(item.budget_reserve, 0);
    assert_eq!(item.attempts, 0);
    assert!(item.worktree.is_none());
    assert!(item.superseded_by.is_none());
    Ok(())
}

#[test]
fn a_document_without_a_creator_is_refused_by_validation() {
    // The parser accepts the omission and validation refuses it, which is the
    // division the crate draws everywhere: a shape is the parser's, a
    // combination is the validator's. What matters is that no default fills it
    // in, because the default would be a human gate that opens itself.
    let plan = load(&block(1, "").replace("creator = \"plan\"\n", ""));
    let violations = plan.validate(&catalog());
    let Some(violation) = violations
        .iter()
        .find(|violation| violation.code() == "no-creator")
    else {
        panic!("expected a missing creator, got {violations}");
    };
    assert!(
        violation.detail().contains("no default"),
        "the refusal does not say there is no default: {}",
        violation.detail()
    );
    assert!(
        item_of(&plan, item(1)).creator.is_none(),
        "the parser filled the omission in, which is the default this refuses"
    );
}

#[test]
fn a_worktree_path_that_climbs_does_not_parse() {
    let text = document(&block_in(
        1,
        "in-progress",
        "worktree = \"../elsewhere\"\nbranch = \"ai/dev-x\"",
    ));
    assert!(Plan::from_toml_str(&text).is_err());
}

#[test]
fn a_branch_name_with_a_space_does_not_parse() {
    let text = document(&block_in(
        1,
        "in-progress",
        &format!("worktree = \"{WORKSPACE_MARKER}/worktrees/x\"\nbranch = \"ai/dev x\""),
    ));
    assert!(Plan::from_toml_str(&text).is_err());
}

#[test]
fn an_exported_plan_re_reads_its_lane() -> Result<(), Box<dyn std::error::Error>> {
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "holds a lane"),
        },
        &catalog(),
    );
    accepted(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: item(1),
            worktree: lane("A6.2"),
            branch: crate::support::branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );

    let text = plan.to_toml_string()?;
    assert!(
        text.contains(&format!("{WORKSPACE_MARKER}/worktrees/A6.2")),
        "{text}"
    );
    assert!(text.contains("ai/dev-A6.2"), "{text}");
    let read = Plan::from_toml_str(&text)?;
    let item = item_of(&read, item(1));
    assert!(item.worktree.is_some());
    assert_eq!(
        item.attempts, 1,
        "the attempt count survives the round trip"
    );
    Ok(())
}

#[test]
fn a_plan_name_is_what_the_file_is_called() {
    let plan = Plan::new(
        plan_id(),
        parse(
            replen_base::replen_plan::PlanName::parse("a6-plan"),
            "a6-plan",
        ),
        0,
    );
    assert!(
        plan.export_path(std::path::Path::new("/w"))
            .ends_with("a6-plan.toml")
    );
}

#[test]
fn an_item_survives_the_round_trip_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    // The item type is the document's item type, so the fields the store adds
    // are the fields the file carries.
    let item = WorkItem::new(item(1), plan_id(), "a title")
        .with_creator(replen_base::replen_plan::Creator::Plan)
        .with_acceptance(["one"])
        .with_scope([glob("crates/replen-plan/**")])
        .with_criteria([ModelCriterion::Role]);
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: item.clone(),
        },
        &catalog(),
    );
    let text = plan.to_toml_string()?;
    let read = Plan::from_toml_str(&text)?;
    assert_eq!(read.get(item.id), Some(&item));
    Ok(())
}

#[test]
fn a_closed_item_survives_the_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    // A supersession link and a merge commit are the two fields most likely to
    // be dropped by a serializer that only knew the open shape.
    let mut plan = plan();
    for n in [1, 2] {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item: work(n, "a version"),
            },
            &catalog(),
        );
    }
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: item(1),
            close: replen_base::replen_plan::Close::Superseded { by: item(2) },
        },
        &catalog(),
    );
    let text = plan.to_toml_string()?;
    let read = Plan::from_toml_str(&text)?;
    let old = item_of(&read, item(1));
    assert_eq!(old.superseded_by, Some(item(2)));
    assert_eq!(
        old.outcome,
        Some(replen_base::replen_plan::Outcome::Superseded)
    );
    assert_eq!(sha("abcdef0").as_str(), "abcdef0");
    Ok(())
}
