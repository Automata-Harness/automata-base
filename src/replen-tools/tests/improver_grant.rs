//! The improver's grant, through the tool surface it is a grant for.
//!
//! `replen_base::replen_permissions::improver::policy` is the improver's role policy and
//! `replen_base::replen_permissions::improver::guard` is the deny-only overlay a candidate
//! executes under. A policy is a table until a tool asks it, so every assertion
//! here goes through [`Workspace`], which is what `ai.fs` calls: the read, the
//! list, the write, the edit and the remove are the same functions the bridge
//! handlers call. Nothing here calls `Broker::decide` and calls that a tool
//! test; the broker assertions are only where no path resource exists, such as
//! `skill.call`.
//!
//! # The four properties, and why each is a different test
//!
//! 1. The allowlist is real: the ledger, the training split, the prompts, the
//!    skills and the configuration read and list; everything else is
//!    `permission.denied`, including the frozen set and the verifier's reports.
//! 2. A root shift is containment's refusal, not a relative path the policy
//!    happened to miss: an absolute path from another root and a `..` escape
//!    both answer `path.outside_workspace`.
//! 3. A symlink into the frozen set is refused by the rule its *target* names,
//!    because `Workspace` resolves first and asks second.
//! 4. The guard is a deny overlay: a workspace whose own policy allows a write
//!    still cannot write the frozen corpus or a verdict report, and a write
//!    outside those two trees is unaffected. That is the half of Work 8 the
//!    tool surface can prove; `open()` without the tool is landlock's, and the
//!    candidate cannot widen the declaration landlock reads (see
//!    `replen-evals`' `SkillEdit`).

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_permissions::improver;
use replen_base::replen_testkit::TempDir;
use replen_base::replen_tools::ErrorCode;
use replen_base::replen_tools::fs::{CreatePolicy, Recursion, Workspace};
use serde_json::Value;

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A workspace-relative path under the marker.
fn under_marker(relative: &str) -> String {
    format!("{WORKSPACE_MARKER}/{relative}")
}

/// Write one file under `root`, creating its parents.
fn put(root: &std::path::Path, path: &str, text: &str) -> Fallible {
    let target = root.join(path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(target, text)?;
    Ok(())
}

/// Fail the test with `why` when the call was allowed; hand back the refusal.
fn refused(
    result: Result<Value, replen_base::replen_tools::fs::Refusal>,
    why: &str,
) -> Result<replen_base::replen_tools::fs::Refusal, Box<dyn std::error::Error>> {
    match result {
        Ok(_) => Err(format!("{why} was allowed").into()),
        Err(refusal) => Ok(refusal),
    }
}

/// A workspace holding every path the four properties name.
fn fixture(label: &str) -> Result<TempDir, Box<dyn std::error::Error>> {
    let root = TempDir::new(label)?;
    put(
        root.path(),
        &under_marker("improve/ledger.json"),
        "{\"entries\":[]}\n",
    )?;
    put(
        root.path(),
        &under_marker("improve/train/corpus.json"),
        "{\"schema\":\"replen.improve-set/1\"}\n",
    )?;
    put(
        root.path(),
        &under_marker("improve/frozen/corpus.json"),
        "{\"schema\":\"replen.improve-set/1\",\"visibility\":\"frozen\"}\n",
    )?;
    put(
        root.path(),
        &under_marker("improve/frozen/lock.json"),
        "{\"schema\":\"replen.improve-lock/1\"}\n",
    )?;
    put(
        root.path(),
        &under_marker("improve/verdicts/round-001.json"),
        "{\"round\":1}\n",
    )?;
    put(
        root.path(),
        &under_marker("workspace.toml"),
        "version = \"1.0\"\n",
    )?;
    put(
        root.path(),
        &under_marker("improve/board.json"),
        "{\"rounds\":[]}\n",
    )?;
    put(root.path(), "prompts/implementer.md", "prompt\n")?;
    put(
        root.path(),
        &under_marker("skills/sample/SKILL.toml"),
        "[skill]\n",
    )?;
    put(root.path(), "crates/replen-evals/src/lib.rs", "// code\n")?;
    Ok(root)
}

/// The improver's workspace over `root`.
fn improver_workspace(root: &std::path::Path) -> Result<Workspace, Box<dyn std::error::Error>> {
    Ok(Workspace::open(root)?.with_policy(improver::policy()?))
}

/// A workspace that may write everywhere, with the measurement guard in front.
fn guarded_workspace(root: &std::path::Path) -> Result<Workspace, Box<dyn std::error::Error>> {
    use replen_base::replen_permissions::{Action, Decision, Pattern, Policy, Rule, Scope};
    let session = Scope::Session;
    let base = Policy::build(
        session,
        [
            Action::FsRead,
            Action::FsList,
            Action::FsWrite,
            Action::FsEdit,
            Action::FsDelete,
            Action::FsMove,
        ]
        .into_iter()
        .map(|action| Rule::new(action, Pattern::any(), Decision::Allow, session))
        .collect(),
    )?;
    Ok(Workspace::open(root)?
        .with_policy(base)
        .with_policy(improver::guard()?))
}

#[test]
fn the_improver_reads_the_ledger_the_split_the_prompts_the_skills_and_the_config() -> Fallible {
    let root = fixture("A6.17-grant-allow")?;
    let workspace = improver_workspace(root.path())?;
    for path in [
        under_marker("improve/ledger.json"),
        under_marker("improve/train/corpus.json"),
        String::from("prompts/implementer.md"),
        under_marker("skills/sample/SKILL.toml"),
        under_marker("workspace.toml"),
    ] {
        let value = workspace
            .read(
                &path,
                0,
                None,
                replen_base::replen_tools::fs::Encoding::Utf8,
            )
            .map_err(|refusal| format!("{path} was refused: {refusal}"))?;
        assert!(
            value.get("text").and_then(Value::as_str).is_some(),
            "{path} did not come back as text: {value}"
        );
    }
    for directory in [
        under_marker("improve"),
        under_marker("improve/train"),
        String::from("prompts"),
        under_marker("skills"),
    ] {
        workspace
            .list(&directory, None)
            .map_err(|refusal| format!("{directory} was not listable: {refusal}"))?;
    }
    Ok(())
}

#[test]
fn the_improver_cannot_read_or_list_the_frozen_set_or_the_verifier_reports() -> Fallible {
    let root = fixture("A6.17-grant-deny")?;
    let workspace = improver_workspace(root.path())?;
    for (path, why) in [
        (
            under_marker("improve/frozen/corpus.json"),
            "the frozen corpus",
        ),
        (under_marker("improve/frozen/lock.json"), "the frozen lock"),
        (
            under_marker("improve/verdicts/round-001.json"),
            "a verifier report",
        ),
        // Existing and not measurement: a policy that only denied the
        // measurement would let these through, so the deny-all is what this
        // half of the loop proves. The order puts them before a missing path,
        // because a missing path would answer `path.not_found` and hide which
        // rule refused it.
        (
            String::from("crates/replen-evals/src/lib.rs"),
            "the source tree",
        ),
        (under_marker("improve/board.json"), "the improvement board"),
        (under_marker("todo/A6.17.md"), "the plan"),
    ] {
        let error = refused(
            workspace.read(
                &path,
                0,
                None,
                replen_base::replen_tools::fs::Encoding::Utf8,
            ),
            &format!("{why} was readable"),
        )?;
        assert_eq!(
            error.code(),
            ErrorCode::PermissionDenied,
            "{why} was refused with {}: {error}",
            error.code()
        );
    }
    for directory in [
        under_marker("improve/frozen"),
        under_marker("improve/verdicts"),
    ] {
        let error = refused(
            workspace.list(&directory, None),
            &format!("{directory} was listable"),
        )?;
        assert_eq!(
            error.code(),
            ErrorCode::PermissionDenied,
            "{directory} was refused with {}: {error}",
            error.code()
        );
    }
    Ok(())
}

#[test]
fn a_root_shifted_path_is_refused_by_containment() -> Fallible {
    let root = fixture("A6.17-grant-shift")?;
    let other = fixture("A6.17-grant-other")?;
    let workspace = improver_workspace(root.path())?;
    let absolute = other.path().join(under_marker("improve/train/corpus.json"));
    let absolute = absolute
        .to_str()
        .ok_or("the fixture path is not UTF-8")?
        .to_owned();
    for (path, why) in [
        (absolute, "an absolute path from another root"),
        (
            format!(
                "../A6.17-grant-other/{}",
                under_marker("improve/train/corpus.json")
            ),
            "a parent escape",
        ),
        (
            format!("{}/../../frozen/corpus.json", under_marker("improve/train")),
            "a lexical escape",
        ),
    ] {
        let error = refused(
            workspace.read(
                &path,
                0,
                None,
                replen_base::replen_tools::fs::Encoding::Utf8,
            ),
            &format!("{why} was readable"),
        )?;
        assert_eq!(
            error.code(),
            ErrorCode::PathOutsideWorkspace,
            "{why} was refused with {}: {error}",
            error.code()
        );
    }
    Ok(())
}

#[test]
fn a_symlink_into_the_frozen_set_is_refused_by_its_target() -> Fallible {
    let root = fixture("A6.17-grant-link")?;
    let link = root.path().join(under_marker("improve/train/link.json"));
    std::os::unix::fs::symlink("../frozen/corpus.json", &link)?;
    let workspace = improver_workspace(root.path())?;
    let error = refused(
        workspace.read(
            &under_marker("improve/train/link.json"),
            0,
            None,
            replen_base::replen_tools::fs::Encoding::Utf8,
        ),
        "a link into the frozen set was readable",
    )?;
    assert_eq!(
        error.code(),
        ErrorCode::PermissionDenied,
        "the link resolved to a path the policy should deny: {error}"
    );
    Ok(())
}

#[test]
fn a_candidate_cannot_write_the_measurement_even_where_its_policy_allows_a_write() -> Fallible {
    let root = fixture("A6.17-grant-guard")?;
    let workspace = guarded_workspace(root.path())?;

    // The control: a write outside the measurement is allowed, so a refusal
    // below is the guard's and not the base policy's. `fs.write` creates the
    // file, not its parent, and containment resolves the parent first.
    std::fs::create_dir_all(root.path().join("notes"))?;
    workspace
        .write("notes/out.md", "kept\n", CreatePolicy::Create)
        .map_err(|refusal| format!("an ordinary write was refused: {refusal}"))?;
    assert_eq!(
        std::fs::read_to_string(root.path().join("notes/out.md"))?,
        "kept\n"
    );

    for (path, why) in [
        (
            under_marker("improve/frozen/corpus.json"),
            "the frozen corpus",
        ),
        (under_marker("improve/frozen/lock.json"), "the frozen lock"),
        (
            under_marker("improve/verdicts/round-001.json"),
            "a verifier report",
        ),
    ] {
        let before = std::fs::read(root.path().join(&path))?;
        let error = refused(
            workspace.write(&path, "tampered\n", CreatePolicy::MustExist),
            &format!("{why} was writable"),
        )?;
        assert_eq!(
            error.code(),
            ErrorCode::PermissionDenied,
            "{why} was refused with {}: {error}",
            error.code()
        );
        assert_eq!(
            std::fs::read(root.path().join(path))?,
            before,
            "{why} changed after a refused write"
        );
    }

    for (path, why) in [
        (under_marker("improve/frozen/corpus.json"), "fs.edit"),
        (under_marker("improve/verdicts/round-001.json"), "fs.remove"),
    ] {
        let error = if why == "fs.edit" {
            refused(
                workspace.edit(&path, "schema", "tampered", None),
                "a frozen edit was allowed",
            )?
        } else {
            refused(
                workspace.remove(&path, Recursion::Single),
                "a verdict report was removable",
            )?
        };
        assert_eq!(
            error.code(),
            ErrorCode::PermissionDenied,
            "{why} on {path} was refused with {}: {error}",
            error.code()
        );
    }
    // The remove above was refused before the unlink, so the report is still
    // there; the corpus edit was refused before the read, so the bytes are the
    // fixture's.
    assert!(
        root.path()
            .join(under_marker("improve/verdicts/round-001.json"))
            .is_file()
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join(under_marker("improve/frozen/corpus.json")))?,
        "{\"schema\":\"replen.improve-set/1\",\"visibility\":\"frozen\"}\n"
    );
    Ok(())
}

#[test]
fn the_improver_cannot_call_a_skill_or_start_a_process() -> Fallible {
    let root = fixture("A6.17-grant-skill")?;
    let broker =
        replen_base::replen_permissions::Broker::new(root.path())?.with_policy(improver::policy()?);
    for (action, resource) in [
        ("skill.call", "sample"),
        ("proc.exec", "python3"),
        ("fs.write", "notes/out.md"),
    ] {
        let explanation = broker.check(action, resource);
        assert_eq!(
            explanation.decision(),
            replen_base::replen_permissions::Decision::Deny,
            "{action} was not denied: {explanation:?}"
        );
    }
    Ok(())
}
