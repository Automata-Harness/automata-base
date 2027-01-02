//! The replay: the recorded flow, replayed headless, and the ways it can diverge.
//!
//! `tests/fixtures/engine.recording.json` is the cassette the item names -
//! `(snapshot, actions, digests)` - recorded against the reference engine. This
//! file resumes the world from its snapshot, replays the commands and compares
//! every digest, so the claim "`step` and `snapshot` make a flow replayable
//! headless" is checked with no GPU, no editor and no display.
//!
//! The four refusals below are what make the replay a check rather than a
//! ceremony: a world that diverges, a stale digest, a tolerance nothing
//! implements and an entry with no ticks each redden, and the mutation that
//! proves the first one is changing a constant in
//! `crates/replen-app/src/engine/headless.rs` (`SPEED_PER_TICK` or the generator's
//! multiplier): the replay then reaches a different digest and says which entry.
//!
//! One more test pins the fixture itself rather than the replay:
//! [`the_committed_recording_holds_no_credential`] reads the file's bytes, because
//! the recording is committed and `Recording::snapshot` is the artifact
//! `app.snapshot` wrote - redacted before its bytes existed. Nothing else can
//! catch a credential put back into it: `Recording::parse` checks the version
//! only, and the digest excludes exactly the fields a redaction replaced, so the
//! `<redacted>` markers are the one part of the fixture a replay cannot defend.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::path::PathBuf;
use std::sync::Arc;

use replen_base::replen_app::adapter::Adapter;
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::engine::headless::HeadlessEngine;
use replen_base::replen_app::engine::recording::{
    EXACT_TOLERANCE, RECORDING_VERSION, Recording, RecordingError, replay,
};
use replen_base::replen_app::engine::scene::{FieldValue, is_secret_field};
use replen_base::replen_app::engine::{Bridge, EngineAdapter};
use replen_base::replen_proto::app::REDACTED;

/// The recording, as the file the gate reads.
fn fixture() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("tests")
        .join("fixtures")
        .join("engine.recording.json")
}

/// The recording, parsed.
fn recording() -> Result<Recording, Box<dyn std::error::Error>> {
    Ok(Recording::read(&fixture())?)
}

/// An adapter resuming `recording`'s world, and the store its artifacts land in.
fn adapter(
    label: &str,
    recording: &Recording,
) -> Result<(replen_base::replen_testkit::TempDir, EngineAdapter), Box<dyn std::error::Error>> {
    let workspace = replen_base::replen_testkit::TempDir::new(label)?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("sessions")
            .join("app")
            .join("out"),
    )?;
    let engine = HeadlessEngine::from_world(recording.resume());
    Ok((
        workspace,
        EngineAdapter::new(Arc::new(engine) as Arc<dyn Bridge>, store),
    ))
}

#[test]
fn the_committed_recording_holds_no_credential() -> Result<(), Box<dyn std::error::Error>> {
    // The fixture is in git, and its `snapshot` is the artifact `app.snapshot`
    // wrote rather than the raw world. That claim has to be checked here because
    // nothing else can: `Recording::parse` checks the version only, and the replay
    // cannot see a leaked value **by design** - `scene::digest` excludes exactly
    // the fields a redaction replaced, so a credential restored into the fixture
    // replays to the same digests. This test reads the bytes, the way
    // `a_password_value_cannot_reach_an_artifact_file` reads a snapshot's.
    let bytes = std::fs::read_to_string(fixture())?;
    let recording = recording()?;

    // The structural half: every field the secret rule covers is the placeholder,
    // whatever its value. It needs no list of credentials to find one, so a
    // secret-bearing field added to the reference world tomorrow is covered the
    // day it is added.
    let mut covered = 0;
    for entity in &recording.snapshot.entities {
        for component in &entity.components {
            for (name, value) in &component.fields {
                if !is_secret_field(&component.name, name) {
                    continue;
                }
                covered += 1;
                assert_eq!(
                    *value,
                    FieldValue::Redacted,
                    "`{}.{}.{name}` is a credential and the committed fixture holds its value",
                    entity.id,
                    component.name
                );
            }
        }
    }
    assert!(
        covered >= 4,
        "the fixture holds {covered} credential fields, and the reference world has four: \
         a fixture that redacts nothing would pass the loop above"
    );

    // And the bytes, which is what a reader of the repository sees: the reference
    // world's own credentials, and the placeholder count, so a fifth secret-bearing
    // field cannot be added without this test being updated deliberately.
    for credential in ["hunter2", "pin-4821", "tok-9931", "ada"] {
        assert!(
            !bytes.contains(credential),
            "the committed fixture carries `{credential}`"
        );
    }
    assert_eq!(
        bytes.matches(REDACTED).count(),
        covered,
        "every credential field is the placeholder in the file, and nothing else is"
    );
    Ok(())
}

#[test]
fn the_recorded_flow_replays_headless() -> Result<(), Box<dyn std::error::Error>> {
    let recording = recording()?;
    assert_eq!(recording.version, RECORDING_VERSION);
    assert_eq!(recording.tolerance, EXACT_TOLERANCE);
    assert_eq!(recording.target, "yard");
    assert_eq!(
        recording.actions.len(),
        recording.digests.len(),
        "one digest per action"
    );
    let (_workspace, adapter) = adapter("app-engine-replay", &recording)?;
    let report = replay(&recording, &adapter)?;
    assert_eq!(report.entries, recording.actions.len());
    assert_eq!(
        report.last_digest,
        recording.digests.last().cloned().unwrap_or_default(),
        "the last entry's digest is the one the recording holds"
    );
    Ok(())
}

#[test]
fn the_recording_snapshot_is_the_world_the_flow_started_from()
-> Result<(), Box<dyn std::error::Error>> {
    // A replay over a different world is a different recording, and the digests
    // are what says so. This is the check itself, run in the failing direction:
    // one step of the generator's state is enough to diverge.
    let mut recording = recording()?;
    recording.snapshot.rng = recording.snapshot.rng.wrapping_add(1);
    let (_workspace, adapter) = adapter("app-engine-replay-diverged", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("a diverged world replayed")?;
    match error {
        RecordingError::Digest { index, .. } => assert_eq!(index, 0, "the first entry diverged"),
        other => panic!("unexpected: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_stale_digest_reds_naming_the_entry() -> Result<(), Box<dyn std::error::Error>> {
    // A recording whose digest list drifted is a recording that stopped
    // describing its own flow, and the replay names the entry rather than
    // reporting a pass over the rows it did not check.
    let mut recording = recording()?;
    if let Some(slot) = recording.digests.get_mut(2) {
        *slot = String::from("00");
    }
    let (_workspace, adapter) = adapter("app-engine-replay-stale", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("a stale digest replayed")?;
    match error {
        RecordingError::Digest { index, .. } => assert_eq!(index, 2),
        other => panic!("unexpected: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_recording_that_claims_a_tolerance_this_build_cannot_make_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // The tolerance is the recording's claim, and the one this build can honour
    // is `exact`. Accepting a weaker claim would turn "we checked the replay" into
    // "we checked something", so the claim is refused instead.
    let mut recording = recording()?;
    recording.tolerance = String::from("one_ulp");
    let (_workspace, adapter) = adapter("app-engine-replay-tolerance", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("a looser tolerance replayed")?;
    match error {
        RecordingError::Tolerance { found, supported } => {
            assert_eq!(found, "one_ulp");
            assert_eq!(supported, EXACT_TOLERANCE);
        }
        other => panic!("unexpected: {other:?}"),
    }
    Ok(())
}

#[test]
fn an_entry_with_no_ticks_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    // An entry that advances nothing has no state to check, so it would be a row
    // the replay could not disagree with.
    let mut recording = recording()?;
    if let Some(entry) = recording.actions.get_mut(0) {
        entry.ticks = 0;
    }
    let (_workspace, adapter) = adapter("app-engine-replay-ticks", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("a tickless entry replayed")?;
    assert!(
        matches!(error, RecordingError::Ticks { index: 0 }),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn a_recording_with_a_digest_too_few_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut recording = recording()?;
    recording.digests.pop();
    let (_workspace, adapter) = adapter("app-engine-replay-lengths", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("a short digest list replayed")?;
    assert!(
        matches!(error, RecordingError::Lengths { .. }),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn the_replay_refuses_a_target_the_adapter_does_not_answer()
-> Result<(), Box<dyn std::error::Error>> {
    let mut recording = recording()?;
    recording.target = String::from("courtyard");
    let (_workspace, adapter) = adapter("app-engine-replay-target", &recording)?;
    let error = replay(&recording, &adapter)
        .err()
        .ok_or("an unreachable target replayed")?;
    match error {
        RecordingError::Target { target, known } => {
            assert_eq!(target, "courtyard");
            assert_eq!(known, ["yard"]);
        }
        other => panic!("unexpected: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_recording_replays_through_the_protocols_own_verbs() -> Result<(), Box<dyn std::error::Error>> {
    // The replay is driven through the adapter's own `act` and `step` - the
    // protocol's verbs - and not through a private path beside them, so a cassette
    // proves the surface a client reaches.
    let recording = recording()?;
    let workspace = replen_base::replen_testkit::TempDir::new("app-engine-replay-registry")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("sessions")
            .join("app")
            .join("out"),
    )?;
    let engine = HeadlessEngine::from_world(recording.resume());
    let adapter = EngineAdapter::new(Arc::new(engine) as Arc<dyn Bridge>, store);
    let described = adapter
        .describe("yard")
        .map_err(|error| error.to_string())?;
    assert!(
        described.actions.contains(&String::from("spawn")),
        "the recording's first command is one the target declares: {:?}",
        described.actions
    );
    let report = replay(&recording, &adapter)?;
    assert_eq!(report.entries, 5);
    Ok(())
}
