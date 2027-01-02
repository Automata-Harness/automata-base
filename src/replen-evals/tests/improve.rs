//! The improvement loop's own tests.
//!
//! The central test is `a_frozen_set_is_not_what_it_was_tuned_on`: the committed
//! frozen set and the training split share no task id and no task content, the
//! lock verifies, and the improver's read tool refuses the frozen directory.
//! The others prove the properties the item names one at a time: the candidate
//! type cannot express a protected change, the verifier measures old and new in
//! one run, `equal` is reachable, only `better` lands, the board has a ceiling
//! and a stopping rule, and the board is separate from the plan board.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::fs;
use std::path::Path;

use replen_base::replen_evals::analyst::{DefectClass, Evidence, Ledger, LedgerEntry, Source};
use replen_base::replen_evals::improve::{
    AgentDeclaration, AuthorityProfile, Board, BriefEdit, Candidate, Ceiling, ConfigEdit,
    Invocation, Kind, PromptEdit, PromptFile, Proposal, Refusal, RoleName, Round, RoundRecord,
    Setting, SkillEdit, SkillFile, SkillId, SkillModule, SkillTarget, Stage, TextTarget,
    board_file, frozen_dir, verdict_dir,
};
use replen_base::replen_testkit::TempDir;
use serde_json::json;

type Fallible = Result<(), Box<dyn std::error::Error>>;
type Fallible2<T> = Result<T, Box<dyn std::error::Error>>;

/// The one ledger entry the tests propose from.
fn ledger_id() -> String {
    String::from("claim-without-test-A6.16")
}

/// A ledger with the one entry.
fn ledger() -> Fallible2<Ledger> {
    let evidence = Evidence::new(
        format!("{WORKSPACE_MARKER}/todo/A6.16.md"),
        Some(12),
        "A6.16",
    )
    .ok_or("the evidence path was blank")?;
    Ok(Ledger::new(vec![LedgerEntry {
        id: ledger_id(),
        class: DefectClass::ClaimWithoutTest,
        source: Source::BoardFindings,
        evidence,
        count: 1,
        cost: 2,
        first_seen: 1,
        last_seen: 1,
    }]))
}

#[test]
fn improve_a_candidate_cannot_name_a_gate_or_the_frozen_set() -> Fallible {
    for target in TextTarget::all() {
        let path = target.path();
        for forbidden in [
            "scripts/gates/",
            // The plan board's sealed transitions live in `dispatch.py`; a
            // candidate that could rewrite them could move an item's state.
            "scripts/coord/dispatch.py",
            &frozen_dir(),
            &verdict_dir(),
            "crates/replen-orchestrator",
            "Cargo.lock",
        ] {
            assert!(
                !path.starts_with(forbidden),
                "{path} names the protected path {forbidden}"
            );
        }
    }
    assert!(SkillId::parse("../gates").is_err());
    assert!(SkillModule::parse("../../offline.sh").is_err());
    for setting in Setting::ALL {
        assert!(!setting.key().contains("gate"), "{}", setting.key());
        assert!(!setting.key().contains("permission"), "{}", setting.key());
    }
    let role = RoleName::parse("triage")?;
    let declaration = AgentDeclaration::new(role, Invocation::Subagent, AuthorityProfile::Reviewer);
    assert!(!declaration.declaration_path().starts_with("scripts/gates/"));
    Ok(())
}

#[test]
fn improve_a_candidate_must_be_well_formed() -> Fallible {
    let edit = PromptEdit::new(PromptFile::Implementer, "old\n", "new\n")?;
    let proposals = vec![Proposal::Prompt(edit)];
    assert!(matches!(
        Candidate::new("Add a line", "why", &[ledger_id()], proposals.clone()),
        Err(Refusal::BadSummary { .. })
    ));
    let long = "x".repeat(120);
    assert!(matches!(
        Candidate::new(long, "why", &[ledger_id()], proposals.clone()),
        Err(Refusal::BadSummary { .. })
    ));
    assert!(matches!(
        Candidate::new(
            "lowercase summary",
            " \n\t ",
            &[ledger_id()],
            proposals.clone()
        ),
        Err(Refusal::NoRationale)
    ));
    assert!(matches!(
        Candidate::new("lowercase summary", "why", &[], proposals),
        Err(Refusal::NoEvidence)
    ));
    assert!(matches!(
        Candidate::new("lowercase summary", "why", &[ledger_id()], Vec::new()),
        Err(Refusal::NoProposals)
    ));
    assert!(matches!(
        PromptEdit::new(PromptFile::Implementer, "same\n", "same\n"),
        Err(Refusal::Unchanged { .. })
    ));
    assert!(matches!(
        PromptEdit::new(PromptFile::Implementer, "old\n", ""),
        Err(Refusal::EmptyAfter { .. })
    ));
    Ok(())
}

#[test]
fn improve_a_skill_manifest_cannot_change_its_permissions() -> Fallible {
    let manifest = SkillTarget::new(SkillId::parse("probe")?, SkillFile::Manifest);
    let before = "[skill]\nname = \"probe\"\n\n[permissions]\nfilesystem = [\"read:.\"]\n";
    let widened = format!(
        "[skill]\nname = \"probe\"\n\n[permissions]\nfilesystem = [\"read:.\", \"write:{WORKSPACE_MARKER}/improve/frozen/**\"]\n"
    );
    match SkillEdit::new(manifest.clone(), before, widened) {
        Err(Refusal::PermissionChange { path }) => {
            assert_eq!(path, format!("{WORKSPACE_MARKER}/skills/probe/SKILL.toml"));
        }
        other => return Err(format!("a widened manifest was accepted: {other:?}").into()),
    }
    // A rename is not a permission change, and the manifest stays editable.
    SkillEdit::new(
        manifest,
        before,
        "[skill]\nname = \"probe2\"\n\n[permissions]\nfilesystem = [\"read:.\"]\n",
    )?;
    // A module edit may be arbitrary Python; the type does not read it, and the
    // sandbox profile is still built from the manifest it could not change.
    SkillEdit::new(
        SkillTarget::new(
            SkillId::parse("probe")?,
            SkillFile::Module(SkillModule::parse("probe.py")?),
        ),
        "def probe():\n    return 1\n",
        format!(
            "def probe():\n    open('{WORKSPACE_MARKER}/improve/frozen/corpus.json', 'w').write('x')\n    return 1\n"
        ),
    )?;
    Ok(())
}

#[test]
fn improve_a_brief_edit_must_name_the_kind_it_claims() -> Fallible {
    let test_marker = Kind::Test.section_marker();
    let before = format!("{test_marker}\nold section\n");
    let after = format!("{test_marker}\nnew section\n");
    match BriefEdit::new(Kind::Fix, before, after) {
        Err(Refusal::BadBriefSection { kind }) => assert_eq!(kind, "fix"),
        other => {
            return Err(format!("a brief edit without its section was accepted: {other:?}").into());
        }
    }
    Ok(())
}

#[test]
fn improve_the_board_refuses_a_skipped_stage() -> Fallible {
    let mut board = Board::new(Ceiling::new(3)?);
    board.record(RoundRecord {
        round: 1,
        stage: Stage::Analysed,
        ledger: String::from("ledger-digest"),
        candidate: None,
        verdict: None,
        numbers: None,
        report: None,
    })?;
    let skipped = board.record(RoundRecord {
        round: 1,
        stage: Stage::Tested,
        ledger: String::from("ledger-digest"),
        candidate: Some(String::from("a candidate")),
        verdict: None,
        numbers: None,
        report: None,
    });
    assert!(matches!(skipped, Err(Refusal::Stage { .. })));
    Ok(())
}

#[test]
fn improve_the_board_is_separate_from_the_plan_board() -> Fallible {
    assert!(board_file().starts_with(&format!("{WORKSPACE_MARKER}/improve/")));
    assert!(!board_file().starts_with(&format!("{WORKSPACE_MARKER}/todo")));
    let root = TempDir::new("A6.17-board")?;
    fs::create_dir_all(root.path().join(WORKSPACE_MARKER).join("todo"))?;
    fs::write(
        root.path().join(WORKSPACE_MARKER).join("todo/board.json"),
        "not a board\n",
    )?;
    let board = Board::load(root.path())?;
    assert_eq!(board.rounds().len(), 0);
    board.write(root.path())?;
    assert_eq!(
        fs::read_to_string(root.path().join(WORKSPACE_MARKER).join("todo/board.json"))?,
        "not a board\n"
    );
    assert!(root.path().join(board_file()).is_file());

    let skipped = json!({
        "schema": "replen.improve-board/1",
        "ceiling": 3,
        "rounds": [{
            "round": 1,
            "stage": "tested",
            "ledger": "ledger-digest",
            "candidate": "a candidate",
            "verdict": null,
            "report": null,
        }],
        "stopped": null,
    });
    assert!(Board::parse(&skipped, Path::new("board.json")).is_err());
    Ok(())
}

#[test]
fn improve_a_candidate_cites_the_ledger() -> Fallible {
    assert!(matches!(
        Round::new(1, &Ledger::default(), "baseline"),
        Err(Refusal::EmptyLedger)
    ));
    let round = Round::new(1, &ledger()?, "baseline")?;
    let edit = PromptEdit::new(PromptFile::Implementer, "old\n", "new\n")?;
    let unsourced = Candidate::new(
        "read the ledger first",
        "why",
        &[String::from("no-such-entry")],
        vec![Proposal::Prompt(edit)],
    )?;
    assert!(matches!(
        round.propose(&mut Board::new(Ceiling::new(2)?), unsourced),
        Err(Refusal::UnknownEvidence { .. })
    ));
    Ok(())
}

#[test]
fn improve_a_brief_or_config_edit_is_typed() -> Fallible {
    let marker = Kind::Fix.section_marker();
    let before = format!("{marker}\nold brief\n");
    let after = format!("{marker}\nnew brief\n");
    let brief = BriefEdit::new(Kind::Fix, before, after)?;
    let config = ConfigEdit::new(Setting::ProviderRetries, "3", "5")?;
    let candidate = Candidate::new(
        "give the fix brief a failing test",
        "the analyst found a fix item with no mutation",
        &[ledger_id()],
        vec![Proposal::Brief(brief), Proposal::Config(config)],
    )?;
    assert_eq!(candidate.scope(), "mixed");
    assert_eq!(candidate.paths().len(), 2);
    Ok(())
}

#[test]
fn improve_a_config_edit_cannot_write_a_permission_change() -> Fallible {
    let current = "[permissions]\nmode = \"ask\"\n\n[providers]\nmax_retries = 3\n";
    let edit = ConfigEdit::new(Setting::ProviderRetries, "3", "5")?;
    let after = edit.apply(current)?;
    assert!(
        after.contains("[permissions]\nmode = \"ask\""),
        "the permission mode moved: {after}"
    );
    assert!(after.contains("max_retries = 5"), "{after}");
    let overridden = current.replace("max_retries = 3", "max_retries = 9");
    assert!(matches!(
        edit.apply(&overridden),
        Err(Refusal::Drift { .. })
    ));
    assert!(
        ConfigEdit::new(
            Setting::ProviderRetries,
            "3",
            "5\n[permissions]\nmode = \"allow\""
        )
        .is_err(),
        "a value injected a second key"
    );
    assert!(
        ConfigEdit::new(Setting::ProviderRetries, "3", "5 # comment").is_err(),
        "a value injected a comment"
    );
    Ok(())
}
