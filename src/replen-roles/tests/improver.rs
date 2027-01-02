//! The improver's grant, from outside the crate.
//!
//! The improvement loop splits the improver from the tester so the author of a
//! change does not measure it. That split needs the improver to be unable to
//! reach the measurement, and this grant is the capability half of it: reads,
//! listing, and no run or write door. The path half is
//! `replen_base::replen_permissions::improver::policy`, exercised through the real `ai.fs`
//! surface in `replen-tools/tests/improver_grant.rs`.

use replen_base::replen_roles::{ReadCapability, RunCapability, improver};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_improver_grant_reads_the_ledger_split_and_prompts() -> Fallible {
    let grant = improver();
    assert!(
        grant.read(&ReadCapability::FsRead).is_some(),
        "the improver cannot read a file"
    );
    assert!(
        grant.read(&ReadCapability::FsList).is_some(),
        "the improver cannot list a directory"
    );
    // The grant is narrower than the reviewer's: it is not a general reader.
    for denied in [
        ReadCapability::GitRead,
        ReadCapability::KnowledgeRead,
        ReadCapability::VaultRead,
        ReadCapability::PlanRead,
        ReadCapability::BudgetRead,
        ReadCapability::Research,
    ] {
        assert!(
            grant.read(&denied).is_none(),
            "the improver holds `{denied}`"
        );
    }
    Ok(())
}

#[test]
fn the_improver_grant_has_no_skill_or_process_door() {
    let grant = improver();
    for denied in [
        RunCapability::SkillCall,
        RunCapability::ProcExec,
        RunCapability::GateRun,
        RunCapability::AgentSpawn,
        RunCapability::AgentCancel,
        RunCapability::BudgetRequest,
    ] {
        assert!(
            grant.run(&denied).is_none(),
            "the improver holds `{denied}`"
        );
    }
    assert!(
        grant.runs().is_empty(),
        "the improver's grant holds a run capability: {:?}",
        grant.runs()
    );
}

#[test]
fn the_improver_grant_is_the_two_reads_and_no_third_door() {
    let grant = improver();
    assert_eq!(
        grant.reads(),
        vec![ReadCapability::FsRead, ReadCapability::FsList],
        "the improver's read set changed"
    );
    // A `ReadOnlyGrant` has no write method (tests/no_write_door.rs holds the
    // method set to five), so "the improver cannot write" is a property of the
    // type. This test pins the value that type is built from.
    assert!(
        grant.runs().is_empty(),
        "a skill call would start arbitrary Python before the broker saw it"
    );
}
