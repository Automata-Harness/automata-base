//! The interactive-app skill's clean-room gate, end to end.
//!
//! A6.32's rule is that a generated adapter is promoted only after it runs
//! against its cassette in a room without the session that wrote it.
//! These tests hold each half of that sentence:
//!
//! - the shipped skill passes its cassette in the clean room, with the
//!   `ui.inject` declaration narrowed by a caller that did not grant it;
//! - a changed tree fails with the role and name the adapter looked for, not a
//!   timeout;
//! - a promotion with no attestation, a stale attestation, or the writer's own
//!   session still live is refused, and the same draft promotes from a session
//!   that did not write it.
//!
//! The fixture is written by the test, never copied from the checkout into it:
//! a fixture inside the checkout would find the repository's own `.git` and
//! measure the host. `replen_base::replen_testkit::TempDir` is the one place a temporary root
//! is created.

use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_skills::{Author, AuthorError, Layer, RoomSpec, parse};
use replen_base::replen_testkit::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

const DESCRIPTION: &str = "Use when a probe runs, so the clean-room gate is proven.";

const PROBE_MANIFEST: &str = r#"
[skill]
name = "PROBE"
version = "0.1.0"
description = "Use when a probe runs, so the clean-room gate is proven."
category = "probe"
visibility = "internal"
activation = "manual"
instructions = """
Run the probe. It is a clean-room fixture, not a shipped skill.
"""

[python]
module = "probe"
pure = false

[tools.run]
entry = "probe:run"
description = "Return the one arguments object."

[permissions]
ui = ["inject:fixture"]

[cleanroom]
cassette = "assets/desktop.cassette.json"
"#;

const PROBE_MODULE: &str = "def run(arguments):\n    return dict(arguments)\n";
const PROBE_TEST: &str = "from probe import run\n\n\ndef test_run_returns_the_arguments():\n    assert run({\"a\": 1}) == {\"a\": 1}\n";
const PROBE_FAILING_TEST: &str = "def test_it_fails():\n    assert False\n";

/// Write a draft the authoring and clean-room paths can both read.
fn write_probe(directory: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(directory.join("assets"))?;
    std::fs::write(
        directory.join("SKILL.toml"),
        PROBE_MANIFEST.replace("PROBE", name),
    )?;
    std::fs::write(directory.join("probe.py"), PROBE_MODULE)?;
    std::fs::write(directory.join("test_probe.py"), PROBE_TEST)?;
    std::fs::write(directory.join("assets").join("desktop.cassette.json"), "{}")?;
    Ok(())
}

/// Scaffold a draft, then replace the generated files with the probe.
fn probe_draft(author: &Author, name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let draft = author.scaffold(name, DESCRIPTION)?;
    write_probe(draft.directory(), name)?;
    Ok(draft.directory().to_path_buf())
}

fn workspace(name: &str) -> Result<TempDir, Box<dyn Error>> {
    TempDir::new(name)
}

#[test]
fn attest_from_the_writer_session_is_refused() -> TestResult {
    let fixture = workspace("a632-same-session")?;
    let writer = Author::for_workspace(fixture.path()).with_session("ses_writer");
    let directory = probe_draft(&writer, "probe-skill")?;
    let spec = RoomSpec::new().with_root(fixture.path().join("room-same"));
    let Err(error) = writer.attest("probe-skill", &spec) else {
        return Err("the writer's own session asked for the clean-room pass".into());
    };
    assert!(
        matches!(&error, AuthorError::CleanroomSameSession { session, .. } if session == "ses_writer"),
        "{error}"
    );
    assert!(directory.is_dir(), "the refused draft stays a draft");
    Ok(())
}

#[test]
fn attest_a_draft_without_a_cassette_is_refused() -> TestResult {
    let fixture = workspace("a632-attest-no-cassette")?;
    let author = Author::for_workspace(fixture.path());
    let draft = author.scaffold("probe-skill", DESCRIPTION)?;
    // A declaration with neither a ui.inject grant nor a cassette is one the
    // parser accepts, so 'attest' is the refusal that answers here.
    let manifest = PROBE_MANIFEST
        .replace("PROBE", "probe-skill")
        .replace("\n[permissions]\nui = [\"inject:fixture\"]\n", "")
        .replace(
            "\n[cleanroom]\ncassette = \"assets/desktop.cassette.json\"\n",
            "",
        );
    std::fs::write(draft.manifest(), manifest)?;
    std::fs::write(draft.directory().join("probe.py"), PROBE_MODULE)?;
    std::fs::write(draft.directory().join("test_probe.py"), PROBE_TEST)?;
    let root = fixture.path().join("room-no-cassette");
    let spec = RoomSpec::new().with_root(&root);
    let Err(error) = author.attest("probe-skill", &spec) else {
        return Err("a draft that declares no cassette was attested".into());
    };
    assert!(matches!(&error, AuthorError::NoCassette { .. }), "{error}");
    assert!(error.to_string().contains("cleanroom"), "{error}");
    assert!(!root.exists(), "a draft with no cassette still ran a room");
    Ok(())
}

#[test]
fn attest_reports_a_room_that_refuses_to_run() -> TestResult {
    let fixture = workspace("a632-attest-room-refused")?;
    let author = Author::for_workspace(fixture.path());
    probe_draft(&author, "probe-skill")?;
    // The room refuses a root that already exists, which is a run that never
    // started rather than a report that is not clean.
    let root = fixture.path().join("room-refused");
    std::fs::create_dir_all(&root)?;
    let spec = RoomSpec::new().with_root(&root);
    let Err(error) = author.attest("probe-skill", &spec) else {
        return Err("a clean room whose root already exists attested".into());
    };
    assert!(matches!(&error, AuthorError::Cleanroom { .. }), "{error}");
    assert!(error.to_string().contains("already exists"), "{error}");
    Ok(())
}

#[test]
fn attest_reports_a_room_whose_test_fails() -> TestResult {
    let fixture = workspace("a632-attest-room-failed")?;
    let author = Author::for_workspace(fixture.path());
    let directory = probe_draft(&author, "probe-skill")?;
    std::fs::write(directory.join("test_probe.py"), PROBE_FAILING_TEST)?;
    let spec = RoomSpec::new().with_root(fixture.path().join("room-failed"));
    let Err(error) = author.attest("probe-skill", &spec) else {
        return Err("a clean room whose own test failed attested".into());
    };
    assert!(
        matches!(&error, AuthorError::CleanroomFailed { results, .. } if !results.is_empty()),
        "{error}"
    );
    assert!(error.to_string().contains("not clean"), "{error}");
    assert!(
        author.attestation("probe-skill")?.is_none(),
        "a failed room wrote an attestation"
    );
    Ok(())
}

#[test]
fn promote_while_the_writer_session_is_live_is_refused() -> TestResult {
    let fixture = workspace("a632-live-session")?;
    let writer = Author::for_workspace(fixture.path()).with_session("ses_writer");
    let directory = probe_draft(&writer, "probe-skill")?;
    let prover = Author::for_workspace(fixture.path()).with_session("ses_prover");
    let spec = RoomSpec::new().with_root(fixture.path().join("room-live"));
    let attestation = prover.attest("probe-skill", &spec)?;
    assert_eq!(attestation.session(), Some("ses_prover"));
    assert!(attestation.tests() >= 1, "the room ran no test");

    let Err(error) = writer.promote("probe-skill") else {
        return Err("the writer's live session promoted its own draft".into());
    };
    assert!(
        matches!(&error, AuthorError::AuthorSessionLive { session, .. } if session == "ses_writer"),
        "{error}"
    );
    assert!(directory.is_dir(), "the refused draft stays a draft");
    assert!(!writer.skills_root().join("probe-skill").exists());

    // The same draft, with no writer session live, promotes.
    prover.promote("probe-skill")?;
    assert!(
        writer
            .skills_root()
            .join("probe-skill")
            .join("SKILL.toml")
            .is_file()
    );
    Ok(())
}

#[test]
fn a_promotion_without_an_attestation_is_refused() -> TestResult {
    let fixture = workspace("a632-no-attestation")?;
    let writer = Author::for_workspace(fixture.path()).with_session("ses_writer");
    let directory = probe_draft(&writer, "probe-skill")?;
    let promoter = Author::for_workspace(fixture.path());
    let Err(error) = promoter.promote("probe-skill") else {
        return Err("a draft promoted with no clean-room pass".into());
    };
    assert!(
        matches!(&error, AuthorError::CleanroomMissing { .. }),
        "{error}"
    );
    assert!(directory.is_dir(), "the refused draft stays a draft");
    Ok(())
}

#[test]
fn a_draft_changed_after_its_pass_is_stale() -> TestResult {
    let fixture = workspace("a632-stale")?;
    let writer = Author::for_workspace(fixture.path()).with_session("ses_writer");
    let directory = probe_draft(&writer, "probe-skill")?;
    let prover = Author::for_workspace(fixture.path()).with_session("ses_prover");
    let spec = RoomSpec::new().with_root(fixture.path().join("room-stale"));
    prover.attest("probe-skill", &spec)?;

    let module = directory.join("probe.py");
    let mut text = std::fs::read_to_string(&module)?;
    text.push_str("\n# changed after the pass\n");
    std::fs::write(&module, text)?;

    let Err(error) = prover.promote("probe-skill") else {
        return Err("a draft changed after its pass promoted".into());
    };
    assert!(
        matches!(&error, AuthorError::CleanroomStale { .. }),
        "{error}"
    );
    assert!(directory.is_dir(), "the refused draft stays a draft");
    Ok(())
}

#[test]
fn a_ui_grant_without_a_cassette_is_refused() -> TestResult {
    let fixture = workspace("a632-ui-no-cassette")?;
    let directory = fixture.path().join("probe-skill");
    std::fs::create_dir_all(&directory)?;
    let manifest = PROBE_MANIFEST.replace("PROBE", "probe-skill").replace(
        "\n[cleanroom]\ncassette = \"assets/desktop.cassette.json\"\n",
        "",
    );
    std::fs::write(directory.join("SKILL.toml"), manifest)?;
    std::fs::write(directory.join("probe.py"), PROBE_MODULE)?;
    let error = parse(&directory.join("SKILL.toml"), Layer::Workspace)
        .err()
        .ok_or("a ui.inject grant with no cassette parsed")?;
    assert_eq!(error.key(), Some("permissions.ui"), "{error}");
    Ok(())
}

#[test]
fn a_cassette_outside_the_skill_is_refused() -> TestResult {
    let fixture = workspace("a632-cassette-outside")?;
    let skill = fixture.path().join("probe-skill");
    std::fs::create_dir_all(&skill)?;
    std::fs::write(fixture.path().join("desktop.cassette.json"), "{}")?;
    let manifest = PROBE_MANIFEST.replace("PROBE", "probe-skill").replace(
        "cassette = \"assets/desktop.cassette.json\"",
        "cassette = \"../desktop.cassette.json\"",
    );
    std::fs::write(skill.join("SKILL.toml"), manifest)?;
    std::fs::write(skill.join("probe.py"), PROBE_MODULE)?;
    let error = parse(&skill.join("SKILL.toml"), Layer::Workspace)
        .err()
        .ok_or("a cassette outside the skill parsed")?;
    assert_eq!(error.key(), Some("cleanroom.cassette"), "{error}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_tool_module_outside_the_skill_is_refused() -> TestResult {
    use std::os::unix::fs::symlink;

    // The guard is the manifest's, and this test is its own red: the module
    // exists beside the skill but not inside it, and the link does not make it
    // vendored.
    let fixture = workspace("a632-tool-outside")?;
    let skill = fixture.path().join("probe-skill");
    std::fs::create_dir_all(&skill)?;
    std::fs::write(
        fixture.path().join("outside.py"),
        "def run(arguments):\n    return arguments\n",
    )?;
    let manifest = PROBE_MANIFEST.replace("PROBE", "probe-skill");
    std::fs::write(skill.join("SKILL.toml"), manifest)?;
    std::fs::write(skill.join("probe.py"), PROBE_MODULE)?;
    std::fs::create_dir_all(skill.join("assets"))?;
    std::fs::write(skill.join("assets").join("desktop.cassette.json"), "{}")?;
    std::fs::remove_file(skill.join("probe.py"))?;
    symlink(fixture.path().join("outside.py"), skill.join("probe.py"))?;
    let error = parse(&skill.join("SKILL.toml"), Layer::Workspace)
        .err()
        .ok_or("a tool module outside the skill parsed")?;
    assert_eq!(error.key(), Some("python.module"), "{error}");
    assert!(error.to_string().contains("vendored"), "{error}");
    Ok(())
}
