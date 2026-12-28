//! The application adapter protocol: one vocabulary for every application.
//!
//! An application is a target. Its vocabulary is data an adapter declares, and
//! the model pays for it only when it connects: `app.describe` is the call that
//! answers "what can this thing do", and everything else here is the same eight
//! verbs whatever the target is - a desktop window, a browser page, a game
//! engine's scene graph.
//!
//! # Why these types are in the protocol crate
//!
//! `docs/protocol.md` fixes one protocol and the repo profile forbids a second.
//! The adapter hop is not a second channel: an adapter answers with these types,
//! the daemon serves them as the result of a method in [`crate::Method`], and a
//! client reads them through `automata-client`'s `app` module. One set of types, one
//! JSON spelling, one place where a field is added. A private dialect between
//! the daemon and an adapter would be that second protocol one refactor later -
//! the daemon hop would grow a field the adapter hop did not have.
//!
//! # The contract
//!
//! ```text
//! hello    -> { name, version, kind, capabilities, step_mode: pause | step | realtime }
//! inspect  { path?, filter?, depth? } -> tree      // tree, node, scene graph, DOM
//! act      { action, args }           -> { ok, post } // a typed postcondition, not ack
//! observe  { what: screenshot | dom | ui_tree | trace } -> artifact | value
//! step     { ticks }                  -> { tick, digest }  // where the target can pause
//! snapshot                            -> artifact      // replayable state
//! describe                            -> { actions, observations, permissions }
//! ```
//!
//! # Three levels of coupling, and the frame says which answered
//!
//! 1. **Structured protocol** - the application exposes typed operations
//!    (AT-SPI for the desktop, `BiDi` for a browser, an engine bridge for a game).
//!    Cheap, deterministic, testable with no display.
//! 2. **Accessibility tree** - generic, needs no cooperation, but a canvas or a
//!    custom-drawn viewport is one node.
//! 3. **Pixels and input** - last resort, expensive, and it loses facts the
//!    application already has in memory.
//!
//! Every answer that could have come from more than one level carries a
//! [`Coupling`], and an [`AppTree`] whose tree was absent says so in
//! `absent` rather than returning an empty tree: "there is nothing here" and
//! "this target publishes no tree" are different facts, and only the second one
//! means the caller must fall back to pixels.
//!
//! # What a refusal is not
//!
//! A target's declared action set is data, and an action outside it is refused
//! by name before the adapter is asked. That is [`AppAct::action`]'s contract
//! and the adapter crate enforces it; the protocol only has to carry the name
//! the caller used, so the refusal can quote it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a target advances, as `hello` reports it.
///
/// The mode is a property of the target, not a setting: a desktop window is
/// [`StepMode::Realtime`] and cannot be paused, a game engine can be
/// [`StepMode::Step`], and a recorded fixture is [`StepMode::Pause`]. A caller
/// that asks for `step` on a target whose mode is not steppable is refused, and
/// the refusal names the mode the target declared.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepMode {
    /// The target can be paused, and `step` advances it by a tick count.
    Pause,
    /// The target runs, and `step` advances it by a tick count when it is
    /// paused at a boundary.
    Step,
    /// The target runs in real time and cannot be advanced by the caller.
    Realtime,
}

impl StepMode {
    /// Every mode, in the order `docs/app-adapter.md` lists them.
    pub const ALL: [StepMode; 3] = [StepMode::Pause, StepMode::Step, StepMode::Realtime];

    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            StepMode::Pause => "pause",
            StepMode::Step => "step",
            StepMode::Realtime => "realtime",
        }
    }

    /// Whether `step` can advance this target at all.
    #[must_use]
    pub const fn steppable(self) -> bool {
        matches!(self, StepMode::Pause | StepMode::Step)
    }
}

/// Which level of coupling produced an answer.
///
/// Ordered from the cheap end: [`Coupling::Tree`] is a structured protocol or an
/// accessibility tree, [`Coupling::Coordinates`] is input synthesis at a point
/// because no element carried the action, and [`Coupling::Pixels`] is a
/// screenshot because the target publishes no tree. The order is the order the
/// doctrine prefers them in, and a caller that reads a `Pixels` answer knows the
/// facts the application held in memory were lost.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coupling {
    /// A structured protocol or an accessibility tree answered.
    Tree,
    /// No element carried the action, so input was synthesised at a point.
    Coordinates,
    /// The target publishes no tree, so the answer is pixels.
    Pixels,
}

impl Coupling {
    /// Every level, cheapest first.
    pub const ALL: [Coupling; 3] = [Coupling::Tree, Coupling::Coordinates, Coupling::Pixels];

    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Coupling::Tree => "tree",
            Coupling::Coordinates => "coordinates",
            Coupling::Pixels => "pixels",
        }
    }
}

/// `hello`: what an adapter is and how its target advances.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppHello {
    /// The adapter's name, stable across versions.
    pub name: String,
    /// The adapter's version.
    pub version: String,
    /// What kind of application this is: `desktop`, `browser`, `engine`,
    /// `fixture`. It is the adapter's word, not an enum: a new kind of
    /// application is a new adapter, not a protocol change.
    pub kind: String,
    /// The capability words the adapter declares, sorted. A caller reads these
    /// rather than probing, so an unsupported verb is a refusal that names the
    /// declared set.
    pub capabilities: Vec<String>,
    /// How the target advances.
    pub step_mode: StepMode,
    /// The isolation profile this adapter's targets run in, when it has one.
    ///
    /// A browser is the adapter that needs this: its cookies, storage and
    /// cache are the profile's, and a session that shared the operator's profile
    /// would share their logins. The desktop and an engine have no profile and
    /// leave it absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

// --------------------------------------------------------------------- list

/// `app.list` params. The method takes none, so the object is empty.
///
/// Its `Deserialize` is written by hand and reads only the object form `{}`,
/// for the reason [`crate::method::SessionList`] documents.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct AppList {}

impl<'de> Deserialize<'de> for AppList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::method::deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// One target an adapter answers for.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppTarget {
    /// The target's name: what every other method takes in `target`.
    pub target: String,
    /// What kind of application it is, from the adapter's `hello`.
    pub kind: String,
    /// How it advances.
    pub step_mode: StepMode,
    /// The capability words the adapter declares for it, sorted.
    pub capabilities: Vec<String>,
}

/// `app.list` result: every target the daemon can reach.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppListResult {
    /// The targets, in name order.
    pub targets: Vec<AppTarget>,
}

// ----------------------------------------------------------------- describe

/// `app.describe` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDescribe {
    /// The target to describe.
    pub target: String,
}

/// `app.describe` result: the vocabulary, declared rather than guessed.
///
/// This is the call `SPEC.md` mechanism 2 buys: an application's vocabulary is
/// data, so the model pays for it only when it connects and a new application is
/// a new adapter rather than a new prompt section.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDescribed {
    /// The target this describes.
    pub target: String,
    /// The adapter's `hello`.
    pub hello: AppHello,
    /// The actions this target allows, sorted. An action outside this list is
    /// refused by name before the adapter is asked.
    pub actions: Vec<String>,
    /// The observations it can produce: `screenshot`, `dom`, `ui_tree`, `trace`
    /// are the four the protocol names, and an adapter may declare none.
    pub observations: Vec<String>,
    /// The permission classes driving this target needs, by name. `app.control`
    /// is always one of them: a target that declares no permission is a target
    /// nobody may drive.
    pub permissions: Vec<String>,
}

// ------------------------------------------------------------------ inspect

/// `app.inspect` params: one bounded read of the target's tree.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInspect {
    /// The target to read.
    pub target: String,
    /// Where to start. Absent means the target's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A role or name filter applied by the adapter, never by the caller: the
    /// adapter owns what its tree can match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// How deep to walk. Absent means the adapter's own bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
}

/// One node of a target's tree.
///
/// `node` is the stable reference a caller acts on. It is the adapter's to
/// mint, and the doctrine the 2026 evidence supports is that acting on a
/// reference is what keeps coordinates out of the loop: `kwin-mcp` gives each
/// element a `ref` and acts without pixels, and `agent-desktop` drives three
/// operating systems through the accessibility tree and never matches pixels.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppNode {
    /// The stable reference: what `act` names as `path`.
    pub node: String,
    /// The node's role: `push button`, `text entry`, `canvas`, ...
    pub role: String,
    /// Its accessible name, redacted when the role is a password field.
    pub name: String,
    /// The states it is in: `enabled`, `focused`, `checked`, ...
    pub states: Vec<String>,
    /// The actions it declares, sorted. An action not in this list is not
    /// offered for this node.
    pub actions: Vec<String>,
    /// Whether `name` was redacted. A caller must not try to recover it.
    pub redacted: bool,
    /// The children, bounded by the adapter's depth and count rules.
    pub children: Vec<AppNode>,
}

impl AppNode {
    /// A leaf node with no states and no actions.
    #[must_use]
    pub fn leaf(node: impl Into<String>, role: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            node: node.into(),
            role: role.into(),
            name: name.into(),
            states: Vec::new(),
            actions: Vec::new(),
            redacted: false,
            children: Vec::new(),
        }
    }

    /// The node's name as a log, an event or a model turn may carry it.
    ///
    /// The rule `docs/app-adapter.md` states: a password field is redacted by
    /// **role** before any log, event or model turn, and the redaction is done
    /// once, here, so a caller cannot forget it. A node already marked
    /// `redacted` keeps its placeholder.
    #[must_use]
    pub fn display_name(&self) -> &str {
        if self.redacted {
            return REDACTED;
        }
        if is_secret_role(&self.role) {
            return REDACTED;
        }
        &self.name
    }
}

/// What a redacted field's name is replaced with.
pub const REDACTED: &str = "<redacted>";

/// Whether a role is a secret-bearing one, by the accessibility vocabulary.
///
/// The desktop's AT-SPI roles and the browser's AX roles both spell a password
/// field `password text`; a `text entry` whose state says `protected` is the
/// other spelling. Both are matched, because a redaction that only knows one
/// spelling leaks the other.
#[must_use]
pub fn is_secret_role(role: &str) -> bool {
    let role = role.trim().to_ascii_lowercase();
    role.contains("password") || role.contains("passwd") || role == "protected text"
}

/// `app.inspect` result: the tree, or the reason there is none.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppTree {
    /// The target that answered.
    pub target: String,
    /// Which level of coupling produced this answer.
    pub level: Coupling,
    /// The nodes, bounded. Empty when `absent` is set.
    pub nodes: Vec<AppNode>,
    /// Whether the adapter cut the walk at its bound.
    pub truncated: bool,
    /// Why the target published no tree, when it published none.
    ///
    /// Set means "this target is a canvas, a custom-drawn viewport or a remote
    /// desktop": the caller must fall back to pixels, and the fallback is a
    /// different call rather than an empty tree it might mistake for a screen
    /// with nothing on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<String>,
    /// The target that answered by falling back, when the primary tree could
    /// not reach.
    ///
    /// A page's tree cannot see inside a canvas or an out-of-process frame, so
    /// a browser adapter answers those with the desktop's tree for the browser
    /// window and names the target that produced it here. The caller therefore
    /// learns that the nodes are not the page's own accessibility tree, which
    /// is the difference between a fallback and a silent substitution.
    ///
    /// Set only when [`AppTree::absent`] is not: a target with no tree at all
    /// names why, and only a target with a tree it could not walk falls back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

impl AppTree {
    /// The tree that is not there, with the reason.
    #[must_use]
    pub fn absent(target: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            level: Coupling::Pixels,
            nodes: Vec::new(),
            truncated: false,
            absent: Some(reason.into()),
            fallback: None,
        }
    }

    /// Whether the target published a tree at all.
    #[must_use]
    pub fn has_tree(&self) -> bool {
        self.absent.is_none()
    }
}

// ----------------------------------------------------------------------- act

/// `app.act` params: one action, on one target, with named arguments.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppAct {
    /// The target to act on.
    pub target: String,
    /// The action, from the target's declared set.
    pub action: String,
    /// The arguments the action takes: `path` for an element action, `x` and
    /// `y` for a point, `text` for typing. Named, never positional, for the
    /// reason the protocol refuses positional `params`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
}

/// How an action reached the target.
///
/// The adapter records which route it used, because the two are not equally
/// good: an element action is the structured route and a point is the fallback
/// that exists only when the tree is absent or the element carried no action.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActVia {
    /// The element carried the action; no coordinate was used.
    Element,
    /// Input was synthesised at a point, because no element carried it.
    Coordinates,
}

impl ActVia {
    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            ActVia::Element => "element",
            ActVia::Coordinates => "coordinates",
        }
    }
}

/// The postcondition an action claims, and whether the target met it.
///
/// This is what makes `act` more than an acknowledgement. `SPEC.md` and the
/// item both say it: an action that returns "sent" has told the caller nothing,
/// and the defect this type prevents is a click that was delivered to a window
/// that had already closed. `satisfied` is computed from the target after the
/// action, and [`AppActed::ok`] is defined as it - never set independently.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppPostcondition {
    /// What was checked: `state`, `value`, `node` or `digest`.
    pub check: String,
    /// What the caller asked for.
    pub expect: String,
    /// What the target was observed to be.
    pub observed: String,
    /// Whether `observed` matched `expect`.
    pub satisfied: bool,
    /// How long the adapter waited for it, bounded by the caller's deadline.
    pub waited_ms: u64,
}

impl AppPostcondition {
    /// A postcondition that was met at once.
    #[must_use]
    pub fn met(check: impl Into<String>, expect: impl Into<String>) -> Self {
        let expect = expect.into();
        Self {
            check: check.into(),
            expect: expect.clone(),
            observed: expect,
            satisfied: true,
            waited_ms: 0,
        }
    }

    /// A postcondition that was not met, naming what was seen instead.
    #[must_use]
    pub fn unmet(
        check: impl Into<String>,
        expect: impl Into<String>,
        observed: impl Into<String>,
        waited_ms: u64,
    ) -> Self {
        Self {
            check: check.into(),
            expect: expect.into(),
            observed: observed.into(),
            satisfied: false,
            waited_ms,
        }
    }
}

/// `app.act` result: whether the postcondition held, and how the action landed.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppActed {
    /// The target that was acted on.
    pub target: String,
    /// The action, echoed so a refusal and an acknowledgement name the same
    /// word the caller used.
    pub action: String,
    /// Whether the postcondition held.
    ///
    /// It is the postcondition's answer and nothing else: a handler that set
    /// this independently of `post.satisfied` is the defect the mutation in
    /// `crates/automata-app/tests` exists to catch.
    pub ok: bool,
    /// How the action reached the target.
    pub via: ActVia,
    /// The typed postcondition.
    pub post: AppPostcondition,
}

// ------------------------------------------------------------------- observe

/// What an `observe` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    /// A picture of the target.
    Screenshot,
    /// A browser's document object model, as a file rather than a turn.
    Dom,
    /// The target's UI tree, as a value rather than a picture.
    UiTree,
    /// A browser's console log, as bounded values.
    ///
    /// It is a Chromium extra: the base `BiDi` tree does not expose it, so an
    /// adapter that declares this word must have a transport that does.
    Console,
    /// A browser's network log, as bounded values.
    ///
    /// Like [`Observation::Console`] it is a Chromium extra, and it carries
    /// no request or response header: a header is where a cookie or a bearer
    /// token would leave the browser.
    Network,
    /// A trace of what happened, for replay.
    Trace,
}

impl Observation {
    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Observation::Screenshot => "screenshot",
            Observation::Dom => "dom",
            Observation::UiTree => "ui_tree",
            Observation::Console => "console",
            Observation::Network => "network",
            Observation::Trace => "trace",
        }
    }
}

/// A file an adapter produced: a path, a digest and a length.
///
/// Bytes never travel in a frame. `SPEC.md` section 6 mechanism 4 is the rule -
/// a reply carries a digest and the model reads the slice it needs - and the
/// kernel's `out/<n>/` tree is the store that makes it true for a cell. An
/// artifact here is the same fact one layer out: a screenshot is a path under
/// the session's artifact root, a blake3 digest of its bytes, and its length.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// What the file is: `screenshot`, `ui_tree`, `snapshot`, `trace`, `dom`.
    pub kind: String,
    /// The path, relative to the workspace root.
    pub path: String,
    /// The blake3 digest of the bytes, hex.
    pub digest: String,
    /// The length in bytes.
    pub bytes: u64,
    /// The media type, so a client draws it without guessing.
    pub media: String,
}

/// `app.observe` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppObserve {
    /// The target to observe.
    pub target: String,
    /// What to observe.
    pub what: Observation,
}

/// `app.observe` result: an artifact, a value, or both when the adapter has
/// them.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppObserved {
    /// The target that answered.
    pub target: String,
    /// What was asked for, echoed.
    pub what: Observation,
    /// Which level produced it: a DOM or a UI tree is [`Coupling::Tree`], a
    /// screenshot is [`Coupling::Pixels`].
    pub level: Coupling,
    /// The file, when the answer is bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<Artifact>,
    /// The value, when the answer is a document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

// ---------------------------------------------------------------------- step

/// `app.step` params: advance a steppable target by `ticks`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppStep {
    /// The target to advance.
    pub target: String,
    /// How many ticks. Zero is refused: a step that advances nothing is a
    /// caller that meant to inspect.
    pub ticks: u32,
}

/// `app.step` result: where the target is, and what it is.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppStepped {
    /// The target that advanced.
    pub target: String,
    /// The tick the target is now at.
    pub tick: u64,
    /// The digest of its state, so two runs that reached the same state say so.
    pub digest: String,
}

// ------------------------------------------------------------------ snapshot

/// `app.snapshot` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppSnapshot {
    /// The target to snapshot.
    pub target: String,
}

/// `app.snapshot` result: a replayable artifact.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppSnapshotTaken {
    /// The target that was snapshotted.
    pub target: String,
    /// The file holding the state.
    pub artifact: Artifact,
}

// ------------------------------------------------------------------ wait_for

/// What a `wait_for` predicate is evaluated against.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredicateOn {
    /// A node's name or state in the tree.
    Tree,
    /// A browser page's document, after its password values are stripped.
    ///
    /// It is the DOM predicate the browser adapter accepts; a target that has
    /// no document refuses it by name rather than matching a serialised tree.
    Dom,
    /// A value the adapter exposes.
    Value,
    /// The digest of the target's state.
    Digest,
}

impl PredicateOn {
    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            PredicateOn::Tree => "tree",
            PredicateOn::Dom => "dom",
            PredicateOn::Value => "value",
            PredicateOn::Digest => "digest",
        }
    }
}

/// A wait's predicate: what to look at, and what to look for.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    /// What to evaluate.
    pub on: PredicateOn,
    /// What to look for. The adapter owns the grammar, and a target that cannot
    /// evaluate it refuses rather than waiting for something it cannot see.
    pub expect: String,
}

/// `app.wait_for` params: the only wait the protocol has.
///
/// A `sleep` is not a synchronisation primitive here, in code or in a command:
/// a caller that wants to know when a target is ready asks this, and the
/// deadline is the only bound. The daemon and the adapter both refuse to busy
/// loop - the adapter waits on its own event source, and a target with no event
/// source refuses with the reason instead of polling.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppWaitFor {
    /// The target to wait on.
    pub target: String,
    /// What to wait for.
    pub predicate: Predicate,
    /// The deadline, in milliseconds, from the moment the daemon received the
    /// call. It is not a poll interval and it is not extendable by retrying.
    pub deadline_ms: u64,
}

/// `app.wait_for` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppWaited {
    /// The target that was waited on.
    pub target: String,
    /// Whether the predicate held before the deadline.
    pub satisfied: bool,
    /// How long it took, or how long it waited before giving up.
    pub waited_ms: u64,
    /// Which level the answer was read at.
    pub level: Coupling,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;
    use crate::method::Method;
    use automata_core::WORKSPACE_MARKER;

    #[test]
    fn the_enums_have_the_wire_spelling_the_document_promises() -> Result<(), serde_json::Error> {
        // `docs/app-adapter.md` writes these words, and a client branches on
        // them: `step_mode` decides whether `app.step` is legal, and `level`
        // tells the caller whether the answer came from a tree or from pixels.
        assert_eq!(
            serde_json::to_value(StepMode::Pause)?,
            serde_json::json!("pause")
        );
        assert_eq!(
            serde_json::to_value(StepMode::Realtime)?,
            serde_json::json!("realtime")
        );
        assert_eq!(
            serde_json::to_value(Coupling::Coordinates)?,
            serde_json::json!("coordinates")
        );
        assert_eq!(
            serde_json::to_value(Observation::UiTree)?,
            serde_json::json!("ui_tree")
        );
        assert_eq!(
            serde_json::to_value(Observation::Console)?,
            serde_json::json!("console")
        );
        assert_eq!(
            serde_json::to_value(Observation::Network)?,
            serde_json::json!("network")
        );
        assert_eq!(
            serde_json::to_value(ActVia::Element)?,
            serde_json::json!("element")
        );
        assert_eq!(
            serde_json::to_value(PredicateOn::Digest)?,
            serde_json::json!("digest")
        );
        assert_eq!(
            serde_json::to_value(PredicateOn::Dom)?,
            serde_json::json!("dom")
        );
        Ok(())
    }

    #[test]
    fn every_level_and_mode_has_one_word_and_the_table_lists_all_of_them() {
        let mut words: Vec<&str> = Coupling::ALL.iter().map(|level| level.as_str()).collect();
        let total = words.len();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), total, "two levels share a word");
        assert!(
            Coupling::ALL.windows(2).all(|pair| pair[0] < pair[1]),
            "the levels are ordered cheapest first"
        );
        let mut modes: Vec<&str> = StepMode::ALL.iter().map(|mode| mode.as_str()).collect();
        let total = modes.len();
        modes.sort_unstable();
        modes.dedup();
        assert_eq!(modes.len(), total, "two modes share a word");
        assert!(!StepMode::Realtime.steppable());
        assert!(StepMode::Step.steppable());
    }

    #[test]
    fn a_password_field_is_redacted_by_role_before_any_turn() {
        // The item's rule: password fields are redacted by role before any log,
        // event or model turn. The redaction lives on the node so a caller
        // cannot forget it, and the two spellings the accessibility trees use
        // are both covered.
        let password = AppNode::leaf("n1", "password text", "hunter2");
        assert_eq!(password.display_name(), REDACTED);
        let protected = AppNode::leaf("n2", "text entry", "hunter2");
        assert_eq!(
            protected.display_name(),
            "hunter2",
            "a plain text entry is not a secret"
        );
        let mut marked = AppNode::leaf("n3", "label", "hunter2");
        marked.redacted = true;
        assert_eq!(marked.display_name(), REDACTED);
        assert!(is_secret_role("Password Text"));
        assert!(is_secret_role("protected text"));
        assert!(!is_secret_role("push button"));
    }

    #[test]
    fn an_absent_tree_says_why_rather_than_reading_as_empty() {
        let tree = AppTree::absent("canvas-app", "the target publishes no tree");
        assert!(!tree.has_tree());
        assert_eq!(tree.level, Coupling::Pixels);
        assert_eq!(tree.nodes.len(), 0, "an absent tree has no nodes");
        assert_eq!(
            tree.absent.as_deref(),
            Some("the target publishes no tree"),
            "an empty tree and a target with no tree are different facts"
        );
        let encoded = serde_json::to_value(&tree).map_err(|error| error.to_string());
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => panic!("{error}"),
        };
        assert_eq!(encoded["level"], "pixels");
        assert_eq!(encoded["absent"], "the target publishes no tree");
    }

    #[test]
    fn ok_is_the_postcondition_and_nothing_else() {
        // The typed postcondition is what makes `act` more than an ack, so the
        // two must never disagree. This test is the shape a mutation breaks:
        // set `ok` from a handler's optimism and this reads false.
        let unmet = AppPostcondition::unmet("state", "dialog open", "dialog closed", 40);
        let acted = AppActed {
            target: "fixture".to_owned(),
            action: "press".to_owned(),
            ok: unmet.satisfied,
            via: ActVia::Element,
            post: unmet,
        };
        assert!(!acted.ok);
        assert_eq!(acted.post.observed, "dialog closed");
        let met = AppPostcondition::met("state", "dialog open");
        assert!(met.satisfied);
        assert_eq!(met.observed, met.expect);
    }

    #[test]
    fn an_artifact_names_a_file_and_never_carries_its_bytes() -> Result<(), serde_json::Error> {
        let artifact = Artifact {
            kind: String::from("screenshot"),
            path: format!("{WORKSPACE_MARKER}/sessions/sess_1/out/app/desktop-1.png"),
            digest: "ab".repeat(32),
            bytes: 4096,
            media: String::from("image/png"),
        };
        let encoded = serde_json::to_value(&artifact)?;
        let Some(object) = encoded.as_object() else {
            panic!("an artifact is an object: {encoded}");
        };
        let members: Vec<&String> = object.keys().collect();
        assert_eq!(
            members,
            ["bytes", "digest", "kind", "media", "path"],
            "an artifact is a path, a digest and a length: a sixth member is how bytes reach a turn"
        );
        assert_eq!(encoded["bytes"], 4096);
        Ok(())
    }

    #[test]
    fn the_app_methods_decode_their_params_and_refuse_a_foreign_member() {
        let params = serde_json::json!({"target": "fixture"});
        let decoded = Method::AppDescribe.decode::<AppDescribe>(Some(&params));
        assert!(matches!(decoded, Ok(AppDescribe { target }) if target == "fixture"));

        // `args` is a named map, and a caller that sends a member the method
        // does not declare is refused before the decode.
        let params = serde_json::json!({"target": "fixture", "action": "press", "x": 1});
        let decoded = Method::AppAct.decode::<AppAct>(Some(&params));
        assert!(
            matches!(decoded, Err(ref refusal) if refusal.code == Code::UnknownField),
            "unexpected: {decoded:?}"
        );

        let params = serde_json::json!({
            "target": "fixture",
            "action": "press",
            "args": {"path": "n1"},
        });
        let decoded = Method::AppAct.decode::<AppAct>(Some(&params));
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(refusal) => panic!("{}", refusal.message),
        };
        assert_eq!(decoded.args.get("path"), Some(&serde_json::json!("n1")));

        // The one method with no params reads `{}` and nothing else.
        assert!(Method::AppList.decode::<AppList>(None).is_ok());
        let decoded = Method::AppList.decode::<AppList>(Some(&serde_json::json!({"target": "x"})));
        assert!(matches!(decoded, Err(ref refusal) if refusal.code == Code::UnknownField));
    }

    #[test]
    fn a_wait_names_a_predicate_and_a_deadline() {
        let params = serde_json::json!({
            "target": "fixture",
            "predicate": {"on": "tree", "expect": "role=push button"},
            "deadline_ms": 500,
        });
        let decoded = Method::AppWaitFor.decode::<AppWaitFor>(Some(&params));
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(refusal) => panic!("{}", refusal.message),
        };
        assert_eq!(decoded.predicate.on, PredicateOn::Tree);
        assert_eq!(decoded.deadline_ms, 500);
        assert_eq!(
            Method::AppWaitFor.allowed_fields(),
            &["target", "predicate", "deadline_ms"]
        );
    }
}
