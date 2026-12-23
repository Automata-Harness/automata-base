//! The replay cassette: `(snapshot, actions, digests)`, replayed headless.
//!
//! A snapshot alone proves nothing. What makes a flow replayable is the triple:
//! the world it started from, the commands it was given, and the digest after
//! every one of them. [`replay`] resumes the world, delivers the commands and
//! compares the digests, so the offline gate proves determinism with no GPU, no
//! editor and no display.
//!
//! # The document
//!
//! ```json
//! {
//!   "version": 1,
//!   "target": "yard",
//!   "tolerance": "exact",
//!   "snapshot": {"level": "yard", "tick": 0, "timestep_ms": 16, ...},
//!   "actions": [
//!     {"action": "spawn", "args": {"tag": "prop", "name": "crate-2"}, "ok": true, "ticks": 2}
//!   ],
//!   "digests": ["..."]
//! }
//! ```
//!
//! `snapshot` is the world the flow started from, as `app.snapshot` wrote it:
//! redacted, so a recording committed to a repository holds no credential. The
//! replay still matches, because the digest excludes what the redaction replaced -
//! which is also why a replay cannot catch a credential restored into the
//! document. That one claim is the fixture's own test,
//! `the_committed_recording_holds_no_credential`, which reads the file's bytes.
//!
//! `digests` has one row per action, and the row is the digest `app.step` answered
//! **after** that action and its ticks. One row per action rather than one per
//! tick is deliberate: a digest the replay computes for itself would prove that
//! the replay agrees with the replay, and only an adapter's own answer proves that
//! the adapter's digest is stable.
//!
//! # The tolerance, stated
//!
//! A replay is a claim about determinism, and the claim is only as strong as the
//! state's arithmetic. [`EXACT_TOLERANCE`] is the claim this build can make: the
//! reference world is integer state with a seeded generator whose position is part
//! of the snapshot, so the same recording produces the same digests on any
//! machine. A recording that claims anything else is **refused** rather than
//! replayed with a tolerance nothing implements - a recording is the place the
//! tolerance is written down, so it is the place it is checked.
//!
//! # What the digest excludes
//!
//! [`crate::engine::scene::digest`] hashes the redacted world, so a change
//! confined to a credential reads as "the world did not change". That is the safe
//! direction and it is also the tolerance: a secret-bearing field is not part of
//! the replay's claim. `crates/automata-app/tests/engine_flow.rs` proves a redacted
//! snapshot reaches the same digest as the live world, and `docs/app-adapter.md`
//! states it.

use std::collections::BTreeMap;
use std::fmt;

use automata_proto::Value;
use automata_proto::app::{AppAct, AppStep};
use serde::{Deserialize, Serialize};

use crate::adapter::Adapter;
use crate::engine::scene::World;

/// The recording format this build reads.
pub const RECORDING_VERSION: u32 = 1;

/// The determinism this build can replay.
///
/// A recording that claims any other tolerance is refused, because a replay that
/// quietly accepted a weaker claim would be a replay of nothing.
pub const EXACT_TOLERANCE: &str = "exact";

/// One recorded entry: a command, the postcondition it claimed, and the ticks
/// that followed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The action, from the target's declared set.
    pub action: String,
    /// The named arguments it was given.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
    /// The postcondition the recording claims held.
    pub ok: bool,
    /// How many ticks were advanced after the command.
    ///
    /// Zero is refused: an entry with no ticks has no state to check, so it would
    /// be a row the replay could not disagree with.
    pub ticks: u32,
}

/// A recorded flow: the world it started from, what it did, and what the world
/// became.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    /// The format version.
    pub version: u32,
    /// The target the flow was recorded against.
    pub target: String,
    /// The determinism the recording claims, which must be [`EXACT_TOLERANCE`].
    pub tolerance: String,
    /// The world the flow started from, as `app.snapshot` wrote it.
    ///
    /// It is the artifact's bytes rather than the raw world, so a recording
    /// committed to a repository holds no credential: `scene::redact` has already
    /// replaced every secret-bearing field. The replay still matches, because
    /// `scene::digest` excludes what the redaction replaced, and
    /// `a_redacted_snapshot_replays_to_the_same_digest` is that claim as a test.
    ///
    /// **Nothing in this type can enforce it**, which is why the fixture has its
    /// own test: [`Recording::parse`] checks the version only, and a credential put
    /// back into the document is a valid [`crate::engine::scene::FieldValue::Text`]
    /// that replays to the same digests, because the digest excludes the fields a
    /// redaction replaced. `the_committed_recording_holds_no_credential` reads the
    /// committed file's bytes and reds when one is there.
    pub snapshot: World,
    /// The commands, in the order they were delivered.
    pub actions: Vec<Entry>,
    /// One digest per action, as `app.step` answered it.
    pub digests: Vec<String>,
}

/// What one replay proved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    /// How many entries were replayed.
    pub entries: usize,
    /// The digest the last entry reached.
    pub last_digest: String,
}

/// Why a recording could not be read, or replayed faithfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingError {
    /// The document is not the JSON this format is.
    Parse {
        /// The parser's own words.
        reason: String,
    },
    /// The document names a version this build cannot read.
    Version {
        /// The version it named.
        found: u32,
        /// The version this build speaks.
        supported: u32,
    },
    /// The document claims a determinism this build cannot honour.
    Tolerance {
        /// The claim it made.
        found: String,
        /// The one claim this build makes.
        supported: String,
    },
    /// The action list and the digest list disagree about how many entries there
    /// are.
    Lengths {
        /// How many actions the recording holds.
        actions: usize,
        /// How many digests it holds.
        digests: usize,
    },
    /// An entry advances no ticks, so it has nothing to check.
    Ticks {
        /// The entry's index.
        index: usize,
    },
    /// The adapter does not answer for the recording's target.
    Target {
        /// The target the recording names.
        target: String,
        /// The targets the adapter does answer for.
        known: Vec<String>,
    },
    /// The adapter refused a verb the replay needed.
    Refused {
        /// The entry's index, or `None` for a call before the first entry.
        index: Option<usize>,
        /// The adapter's own sentence.
        reason: String,
    },
    /// The postcondition the recording claims did not hold on replay.
    Postcondition {
        /// The entry's index.
        index: usize,
        /// The action.
        action: String,
        /// What the recording claims.
        expected: bool,
        /// What the replay observed.
        observed: bool,
    },
    /// The world's digest is not the one the recording holds.
    Digest {
        /// The entry's index.
        index: usize,
        /// The tick the replay reached.
        tick: u64,
        /// The recorded digest.
        expected: String,
        /// The digest the replay produced.
        observed: String,
    },
}

impl fmt::Display for RecordingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordingError::Parse { reason } => {
                write!(formatter, "the recording is not readable: {reason}")
            }
            RecordingError::Version { found, supported } => write!(
                formatter,
                "recording version {found} is not readable here: this build speaks {supported}"
            ),
            RecordingError::Tolerance { found, supported } => write!(
                formatter,
                "the recording claims `{found}` determinism and this build can only replay `{supported}`"
            ),
            RecordingError::Lengths { actions, digests } => write!(
                formatter,
                "the recording holds {actions} actions and {digests} digests: a replay checks one digest per action"
            ),
            RecordingError::Ticks { index } => write!(
                formatter,
                "entry {index} advances no ticks, so it has no state to check"
            ),
            RecordingError::Target { target, known } => write!(
                formatter,
                "the recording names `{target}` and the adapter answers for {}",
                if known.is_empty() {
                    String::from("nothing")
                } else {
                    known.join(", ")
                }
            ),
            RecordingError::Refused { index, reason } => match index {
                Some(index) => write!(formatter, "entry {index} was refused: {reason}"),
                None => write!(formatter, "the adapter refused to answer: {reason}"),
            },
            RecordingError::Postcondition {
                index,
                action,
                expected,
                observed,
            } => write!(
                formatter,
                "entry {index} (`{action}`) recorded `ok: {expected}` and replayed `ok: {observed}`"
            ),
            RecordingError::Digest {
                index,
                tick,
                expected,
                observed,
            } => write!(
                formatter,
                "entry {index} reached tick {tick} with digest {observed}, and the recording holds {expected}"
            ),
        }
    }
}

impl std::error::Error for RecordingError {}

impl Recording {
    /// Parse a recording document.
    ///
    /// # Errors
    ///
    /// [`RecordingError::Parse`] when the document is not this format, and
    /// [`RecordingError::Version`] when it names a version this build cannot
    /// read.
    pub fn parse(text: &str) -> Result<Self, RecordingError> {
        let recording: Recording =
            serde_json::from_str(text).map_err(|error| RecordingError::Parse {
                reason: error.to_string(),
            })?;
        if recording.version != RECORDING_VERSION {
            return Err(RecordingError::Version {
                found: recording.version,
                supported: RECORDING_VERSION,
            });
        }
        Ok(recording)
    }

    /// Read one from a file.
    ///
    /// # Errors
    ///
    /// [`RecordingError::Parse`] naming the path when it cannot be read, and the
    /// refusals of [`Recording::parse`].
    pub fn read(path: &std::path::Path) -> Result<Self, RecordingError> {
        let text = std::fs::read_to_string(path).map_err(|error| RecordingError::Parse {
            reason: format!("{}: {error}", path.display()),
        })?;
        Self::parse(&text)
    }

    /// The world this recording resumes.
    ///
    /// It is a copy rather than a reference so a caller can hand it to an engine
    /// without borrowing the recording for the whole replay.
    #[must_use]
    pub fn resume(&self) -> World {
        self.snapshot.clone()
    }
}

/// Replay a recording through `adapter`, checking every postcondition and every
/// digest.
///
/// The caller builds the world from [`Recording::resume`] and hands the adapter
/// over it; this function does not know which engine it is driving, which is what
/// makes the format a contract rather than a test of one engine.
///
/// # Errors
///
/// [`RecordingError`] naming the first entry that diverged, or the claim the
/// recording makes that this build cannot honour.
pub fn replay(
    recording: &Recording,
    adapter: &dyn Adapter,
) -> Result<ReplayReport, RecordingError> {
    if recording.tolerance != EXACT_TOLERANCE {
        return Err(RecordingError::Tolerance {
            found: recording.tolerance.clone(),
            supported: String::from(EXACT_TOLERANCE),
        });
    }
    if recording.digests.len() != recording.actions.len() {
        return Err(RecordingError::Lengths {
            actions: recording.actions.len(),
            digests: recording.digests.len(),
        });
    }
    let known = adapter
        .targets()
        .map_err(|error| RecordingError::Refused {
            index: None,
            reason: error.to_string(),
        })?
        .into_iter()
        .map(|target| target.target)
        .collect::<Vec<String>>();
    if !known.iter().any(|name| name == &recording.target) {
        return Err(RecordingError::Target {
            target: recording.target.clone(),
            known,
        });
    }
    let mut last_digest = String::new();
    for (index, entry) in recording.actions.iter().enumerate() {
        if entry.ticks == 0 {
            return Err(RecordingError::Ticks { index });
        }
        let acted = adapter
            .act(&AppAct {
                target: recording.target.clone(),
                action: entry.action.clone(),
                args: entry.args.clone(),
            })
            .map_err(|error| RecordingError::Refused {
                index: Some(index),
                reason: error.to_string(),
            })?;
        if acted.ok != entry.ok {
            return Err(RecordingError::Postcondition {
                index,
                action: entry.action.clone(),
                expected: entry.ok,
                observed: acted.ok,
            });
        }
        let stepped = adapter
            .step(&AppStep {
                target: recording.target.clone(),
                ticks: entry.ticks,
            })
            .map_err(|error| RecordingError::Refused {
                index: Some(index),
                reason: error.to_string(),
            })?;
        let expected = recording.digests.get(index).cloned().unwrap_or_default();
        if stepped.digest != expected {
            return Err(RecordingError::Digest {
                index,
                tick: stepped.tick,
                expected,
                observed: stepped.digest,
            });
        }
        last_digest = stepped.digest;
    }
    Ok(ReplayReport {
        entries: recording.actions.len(),
        last_digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"{
      "version": 1,
      "target": "yard",
      "tolerance": "exact",
      "snapshot": {
        "level": "yard", "tick": 0, "timestep_ms": 16, "seed": 1, "rng": 1,
        "player": "player", "inputs": {}, "entities": [], "dialogue": null
      },
      "actions": [{"action": "say", "args": {"line": "hello"}, "ok": true, "ticks": 1}],
      "digests": ["00"]
    }"#;

    #[test]
    fn a_recording_round_trips_through_its_own_document() {
        let parsed = Recording::parse(DOCUMENT);
        assert!(parsed.is_ok(), "unexpected: {parsed:?}");
        let Ok(recording) = parsed else { return };
        assert_eq!(recording.actions.len(), 1);
        assert_eq!(recording.actions[0].ticks, 1);
        let rendered = serde_json::to_string(&recording);
        assert!(rendered.is_ok(), "unexpected: {rendered:?}");
    }

    #[test]
    fn a_recording_from_another_version_is_refused_naming_both() {
        let text = DOCUMENT.replace("\"version\": 1", "\"version\": 2");
        let error = Recording::parse(&text);
        assert!(
            matches!(
                error,
                Err(RecordingError::Version {
                    found: 2,
                    supported: 1
                })
            ),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_recording_with_an_undeclared_member_is_refused() {
        // `deny_unknown_fields` is what makes a drifted fixture a red test rather
        // than a recording that quietly stopped being read.
        let text = DOCUMENT.replace("\"ticks\": 1", "\"ticks\": 1, \"speed\": 2");
        let error = Recording::parse(&text);
        assert!(
            matches!(error, Err(RecordingError::Parse { .. })),
            "unexpected: {error:?}"
        );
    }
}
