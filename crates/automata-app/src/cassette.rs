//! A recorded session bus, so the desktop adapter replays with no display.
//!
//! The gate has no session bus, no display and no application, so the desktop
//! adapter's tree, actions and postconditions would be untested without this.
//! A cassette is a recording of what the bus answered, and [`CassetteBus`]
//! replays it: the same [`Bus`] trait, the same adapter, no display.
//!
//! # The format, and why it is this shape
//!
//! One JSON document a human can read in a diff:
//!
//! ```json
//! {
//!   "version": 1,
//!   "applications": [{"app": "fixture", "name": "Fixture Window"}],
//!   "trees": {"fixture": {"path": "/", "role": "frame", "name": "Fixture", "children": []}},
//!   "invocations": [{"app": "fixture", "path": "/entry", "action": "set_text",
//!                    "effect": {"set_text": "7"}}],
//!   "absent": {"canvas": "the target publishes no tree"},
//!   "screenshots": {"fixture": "89504e47"}
//! }
//! ```
//!
//! A **point** is recorded as an invocation too, because a coordinate that was
//! not recorded is drift in the same way an element action is. Its `path` is the
//! point itself, `<x>,<y>`, its `action` is `point`, and `at` names the node the
//! effect lands on:
//!
//! ```json
//! {"app": "pointer", "path": "30,40", "action": "point",
//!  "effect": {"add_state": "pressed"}, "at": "/mark"}
//! ```
//!
//! `absent` is a map from a target to the reason it publishes no tree. It is a
//! different record from an empty tree: a canvas is one node with nothing under
//! it, and a target that publishes nothing at all must make the adapter answer
//! [`automata_proto::app::AppTree::absent`] so the caller knows to fall back to
//! pixels. Recording it is what lets the gate prove that answer.
//!
//! Three properties are deliberate, and they are the same three `automata-testkit`'s
//! HTTP cassette argues for:
//!
//! - **A miss is an error, never an empty answer.** An invocation the recording
//!   does not hold fails, because a cassette that quietly returned nothing turns
//!   a drifted recording into a passing test.
//! - **An unconsumed record is drift too.** [`CassetteBus::finish`] fails when a
//!   recorded invocation was never asked for, so a recording cannot grow a stale
//!   line and keep passing.
//! - **An effect is data, not code.** A recording says what the bus answered and
//!   what changed; the adapter's postcondition then reads the changed tree,
//!   which is what makes the postcondition a real check rather than a replay of
//!   the recording's own opinion.
//!
//! Screenshots are hex in the file. Bytes belong in a file, not in a frame, and a
//! fixture that carried them as an array of numbers would be a diff nobody reads.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use automata_proto::app::Predicate;
use serde::{Deserialize, Serialize};

use crate::desktop::{Bus, BusApp, BusError, BusNode, redact};

/// The cassette format this build reads.
pub const CASSETTE_VERSION: u32 = 1;

/// Why a cassette could not be read, or replayed faithfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CassetteError {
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
    /// An invocation the recording does not hold.
    Missing {
        /// The application.
        app: String,
        /// The node.
        path: String,
        /// The action.
        action: String,
    },
    /// A recorded invocation nobody asked for.
    Unconsumed {
        /// The application.
        app: String,
        /// The node.
        path: String,
        /// The action.
        action: String,
    },
    /// A hex string in the recording is not hex.
    BadBytes {
        /// The application.
        app: String,
    },
}

impl fmt::Display for CassetteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CassetteError::Parse { reason } => {
                write!(formatter, "the cassette is not readable: {reason}")
            }
            CassetteError::Version { found, supported } => write!(
                formatter,
                "cassette version {found} is not readable here: this build speaks {supported}"
            ),
            CassetteError::Missing { app, path, action } => write!(
                formatter,
                "the cassette holds no `{action}` for `{path}` in `{app}`: the recording has drifted"
            ),
            CassetteError::Unconsumed { app, path, action } => write!(
                formatter,
                "the cassette holds `{action}` for `{path}` in `{app}`, which the run never asked for"
            ),
            CassetteError::BadBytes { app } => {
                write!(formatter, "`{app}`'s screenshot is not a hex string")
            }
        }
    }
}

impl std::error::Error for CassetteError {}

/// What one recorded invocation changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    /// The element's value became this text.
    SetText(String),
    /// The element gained this state.
    AddState(String),
    /// The element's value became this text and it gained this state.
    Both {
        /// The new value.
        text: String,
        /// The state it gained.
        state: String,
    },
    /// Nothing the recording names changed.
    Nothing,
}

/// One recorded element action and its effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    /// The application.
    pub app: String,
    /// The node the action was delivered to.
    pub path: String,
    /// The action, or `point` for a coordinate.
    pub action: String,
    /// What it changed.
    pub effect: Effect,
    /// The node a point's effect lands on. Absent for an element action, whose
    /// effect lands on [`Invocation::path`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A recorded session bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cassette {
    /// The format version.
    pub version: u32,
    /// The applications the bus saw.
    pub applications: Vec<BusApp>,
    /// Their trees, by application name.
    pub trees: BTreeMap<String, BusNode>,
    /// The element actions, and what each changed.
    #[serde(default)]
    pub invocations: Vec<Invocation>,
    /// The targets that publish no tree, and why.
    #[serde(default)]
    pub absent: BTreeMap<String, String>,
    /// Screenshots, as hex, by application name.
    #[serde(default)]
    pub screenshots: BTreeMap<String, String>,
}

impl Cassette {
    /// Parse a cassette document.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Parse`] when the document is not this format, and
    /// [`CassetteError::Version`] when it names a version this build cannot read.
    pub fn parse(text: &str) -> Result<Self, CassetteError> {
        let cassette: Cassette =
            serde_json::from_str(text).map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        if cassette.version != CASSETTE_VERSION {
            return Err(CassetteError::Version {
                found: cassette.version,
                supported: CASSETTE_VERSION,
            });
        }
        Ok(cassette)
    }

    /// Read one from a file.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Parse`] naming the path when it cannot be read, and the
    /// refusals of [`Cassette::parse`].
    pub fn read(path: &std::path::Path) -> Result<Self, CassetteError> {
        let text = std::fs::read_to_string(path).map_err(|error| CassetteError::Parse {
            reason: format!("{}: {error}", path.display()),
        })?;
        Self::parse(&text)
    }
}

/// The state a replay keeps: which invocations were consumed.
#[derive(Default)]
struct Replay {
    consumed: BTreeSet<usize>,
}

/// A [`Bus`] that replays a cassette.
pub struct CassetteBus {
    cassette: Cassette,
    replay: Mutex<Replay>,
    screenshots: BTreeMap<String, Vec<u8>>,
}

impl CassetteBus {
    /// A bus replaying `cassette`.
    ///
    /// # Errors
    ///
    /// [`CassetteError::BadBytes`] when a recorded screenshot is not hex.
    pub fn new(cassette: Cassette) -> Result<Self, CassetteError> {
        let mut screenshots = BTreeMap::new();
        for (app, hex) in &cassette.screenshots {
            screenshots.insert(
                app.clone(),
                decode_hex(hex).ok_or_else(|| CassetteError::BadBytes { app: app.clone() })?,
            );
        }
        Ok(Self {
            cassette,
            replay: Mutex::new(Replay::default()),
            screenshots,
        })
    }

    /// Read a cassette from `path` and replay it.
    ///
    /// # Errors
    ///
    /// The refusals of [`Cassette::read`] and [`CassetteBus::new`].
    pub fn read(path: &std::path::Path) -> Result<Self, CassetteError> {
        Self::new(Cassette::read(path)?)
    }

    /// Fail when the run did not ask for everything the recording holds.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Unconsumed`] naming the first record nobody asked for.
    pub fn finish(&self) -> Result<(), CassetteError> {
        let replay = lock(&self.replay);
        for (index, invocation) in self.cassette.invocations.iter().enumerate() {
            if !replay.consumed.contains(&index) {
                return Err(CassetteError::Unconsumed {
                    app: invocation.app.clone(),
                    path: invocation.path.clone(),
                    action: invocation.action.clone(),
                });
            }
        }
        Ok(())
    }

    /// The tree of one application, with the consumed effects applied.
    fn current(&self, app: &str) -> Result<BusNode, BusError> {
        if let Some(reason) = self.cassette.absent.get(app) {
            return Err(BusError::NoTree {
                app: app.to_owned(),
                reason: reason.clone(),
            });
        }
        let mut tree =
            self.cassette
                .trees
                .get(app)
                .cloned()
                .ok_or_else(|| BusError::UnknownApplication {
                    app: app.to_owned(),
                })?;
        let consumed = {
            let replay = lock(&self.replay);
            replay.consumed.clone()
        };
        for (index, invocation) in self.cassette.invocations.iter().enumerate() {
            if invocation.app != app || !consumed.contains(&index) {
                continue;
            }
            let landed = invocation.at.as_deref().unwrap_or(&invocation.path);
            if let Some(node) = find_mut(&mut tree, landed) {
                match &invocation.effect {
                    Effect::SetText(text) => node.text = Some(text.clone()),
                    Effect::AddState(state) => node.states.push(state.clone()),
                    Effect::Both { text, state } => {
                        node.text = Some(text.clone());
                        node.states.push(state.clone());
                    }
                    Effect::Nothing => {}
                }
            }
        }
        Ok(tree)
    }
}

impl Bus for CassetteBus {
    fn applications(&self) -> Result<Vec<BusApp>, BusError> {
        Ok(self.cassette.applications.clone())
    }

    fn tree(&self, app: &str) -> Result<BusNode, BusError> {
        self.current(app)
    }

    fn invoke(&self, app: &str, path: &str, action: &str) -> Result<(), BusError> {
        let index = self
            .cassette
            .invocations
            .iter()
            .position(|invocation| {
                invocation.app == app && invocation.path == path && invocation.action == action
            })
            .ok_or_else(|| BusError::NoAction {
                app: app.to_owned(),
                path: path.to_owned(),
                action: action.to_owned(),
            })?;
        let first = {
            let mut replay = lock(&self.replay);
            replay.consumed.insert(index)
        };
        if !first {
            return Err(BusError::Failed {
                doing: String::from("replaying an invocation"),
                reason: format!("`{action}` on `{path}` was already replayed once"),
            });
        }
        Ok(())
    }

    fn point(&self, app: &str, x: i32, y: i32) -> Result<(), BusError> {
        // A coordinate is recorded like an element action, and a miss is drift:
        // a point nobody recorded is a point the run should not have made, and
        // answering `Ok` would let a test believe it clicked somewhere.
        let key = format!("{x},{y}");
        let index = self
            .cassette
            .invocations
            .iter()
            .position(|invocation| {
                invocation.app == app && invocation.path == key && invocation.action == "point"
            })
            .ok_or_else(|| BusError::Failed {
                doing: String::from("synthesising input at a point"),
                reason: format!("the cassette holds no point `{key}` for `{app}`"),
            })?;
        let first = {
            let mut replay = lock(&self.replay);
            replay.consumed.insert(index)
        };
        if !first {
            return Err(BusError::Failed {
                doing: String::from("synthesising input at a point"),
                reason: format!("the point `{key}` was already replayed once"),
            });
        }
        Ok(())
    }

    fn screenshot(&self, app: &str) -> Result<Vec<u8>, BusError> {
        self.screenshots
            .get(app)
            .cloned()
            .ok_or_else(|| BusError::UnknownApplication {
                app: app.to_owned(),
            })
    }

    fn snapshot(&self, app: &str) -> Result<BusNode, BusError> {
        self.current(app)
    }

    fn wait(&self, app: &str, predicate: &Predicate, _remaining_ms: u64) -> Result<bool, BusError> {
        // Redacted before the comparison, not after: a predicate is caller
        // input, and a predicate that matched a password value would answer
        // `satisfied` for a string the target never granted. A wait on a secret
        // is a wait that never holds, which is the honest answer.
        let mut tree = self.current(app)?;
        redact(&mut tree);
        let text = serde_json::to_string(&tree).unwrap_or_default();
        Ok(text.contains(&predicate.expect))
    }
}

/// The replay's guard, recovering from a poisoned lock.
///
/// A panic inside a test's assertion poisons the mutex, and a cassette is a
/// fixture: recovering the state is what lets the next assertion report the real
/// failure instead of a poisoned lock. This is the same rule the daemon's `lock`
/// helper applies, and the same reason.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The node at `path`, mutably.
fn find_mut<'a>(node: &'a mut BusNode, path: &str) -> Option<&'a mut BusNode> {
    if node.path == path {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| find_mut(child, path))
}

/// Decode a hex string, or nothing when it is not hex.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let raw = text.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let pair = std::str::from_utf8(&raw[index..index + 2]).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
        index += 2;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"{
      "version": 1,
      "applications": [{"app": "fixture", "name": "Fixture Window"}],
      "trees": {
        "fixture": {
          "path": "/",
          "role": "frame",
          "name": "Fixture",
          "children": [
            {"path": "/entry", "role": "text entry", "name": "Amount",
             "states": [], "actions": ["set_text"], "text": "0"},
            {"path": "/ok", "role": "push button", "name": "OK",
             "states": [], "actions": ["click"]}
          ]
        }
      },
      "invocations": [
        {"app": "fixture", "path": "/entry", "action": "set_text",
         "effect": {"set_text": "7"}},
        {"app": "fixture", "path": "/ok", "action": "click",
         "effect": {"add_state": "pressed"}}
      ],
      "screenshots": {"fixture": "89504e47"}
    }"#;

    fn bus() -> Result<CassetteBus, CassetteError> {
        CassetteBus::new(Cassette::parse(DOCUMENT)?)
    }

    /// A bus call, with the bus's refusal turned into a test failure.
    fn tree(bus: &CassetteBus, app: &str) -> BusNode {
        match bus.tree(app) {
            Ok(tree) => tree,
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn an_invocation_the_recording_holds_changes_the_tree() -> Result<(), CassetteError> {
        let bus = bus()?;
        let before = tree(&bus, "fixture");
        assert_eq!(
            before.children[0].text.as_deref(),
            Some("0"),
            "the recorded tree is the state before any action"
        );
        bus.invoke("fixture", "/entry", "set_text")
            .map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        let after = tree(&bus, "fixture");
        assert_eq!(after.children[0].text.as_deref(), Some("7"));
        assert!(bus.finish().is_err(), "one record is still unconsumed");
        Ok(())
    }

    #[test]
    fn a_miss_is_an_error_and_never_an_empty_answer() -> Result<(), CassetteError> {
        let bus = bus()?;
        let error = bus.invoke("fixture", "/entry", "detonate");
        assert!(
            matches!(error, Err(BusError::NoAction { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_record_nobody_asked_for_is_drift() -> Result<(), CassetteError> {
        let bus = bus()?;
        bus.invoke("fixture", "/entry", "set_text")
            .map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        let error = bus.finish();
        assert!(
            matches!(error, Err(CassetteError::Unconsumed { ref path, .. }) if path == "/ok"),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_cassette_from_another_version_is_refused_naming_both() {
        let document = DOCUMENT.replace("\"version\": 1", "\"version\": 2");
        let error = Cassette::parse(&document);
        assert!(
            matches!(
                error,
                Err(CassetteError::Version {
                    found: 2,
                    supported: 1
                })
            ),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_screenshot_replays_as_the_bytes_it_recorded() -> Result<(), CassetteError> {
        let bus = bus()?;
        let bytes = bus
            .screenshot("fixture")
            .map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        assert_eq!(bytes, vec![0x89, 0x50, 0x4e, 0x47]);
        Ok(())
    }
}
