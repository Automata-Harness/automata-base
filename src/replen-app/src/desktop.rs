//! The desktop adapter: AT-SPI 2 over D-Bus, behind a seam a test can stand in.
//!
//! The desktop is the first adapter, not the only one. It reads the operating
//! system's accessibility tree - `agent-desktop` drives macOS, Windows and Linux
//! that way and never matches pixels - so an element carries a stable `ref` and
//! an action reaches it without a coordinate, which is what `kwin-mcp` proved and
//! what cua.ai's Linux driver does with AT-SPI 2 over D-Bus.
//!
//! # Why the bus is a trait
//!
//! A real session bus needs a display, a D-Bus daemon and an application that
//! publishes a tree. The offline gate has none of the three, and a test that
//! needs them is a test that runs nowhere. So the AT-SPI client is [`Bus`], the
//! adapter above it is ordinary code, and the gate runs the adapter against
//! [`crate::replen_app::cassette::CassetteBus`] - a recorded bus. The live tier is the real
//! one, and it is the live gate's, not this suite's.
//!
//! # Three rules this adapter is where they are enforced
//!
//! - **Element first, coordinates only as the fallback.** An action that names a
//!   `path` is delivered to the element. When the element does not declare the
//!   action and the caller supplied a point, the point is used and the result
//!   says [`crate::replen_proto::app::ActVia::Coordinates`]. A caller always learns which
//!   route its action took, because the two are not equally good.
//! - **A password field is redacted by role.** AT-SPI spells it `password text`
//!   and a protected entry is `protected text`; [`redact`] rewrites the name and
//!   the value, and every path that reports a tree calls it before anything is
//!   serialised - including the snapshot, whose bytes it builds rather than
//!   accepting from the bus. No log, event, model turn or artifact file can
//!   carry the value.
//! - **One pointer, one owner.** This adapter never moves the operator's pointer:
//!   the coordinate fallback is a synthetic event (`XTEST` in the live tier, a
//!   recorded effect offline), and a painted agent cursor or an explicit control
//!   lease is the unattended session's job, not the protocol's.

use std::fmt;
use std::sync::Arc;

use crate::replen_proto::Value;
use crate::replen_proto::app::{
    ActVia, AppAct, AppActed, AppDescribed, AppHello, AppInspect, AppNode, AppObserve, AppObserved,
    AppPostcondition, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree,
    AppWaitFor, AppWaited, Coupling, Observation, Predicate, REDACTED, StepMode, is_secret_role,
};
use serde::{Deserialize, Serialize};

use crate::replen_app::CONTROL_ACTION;
use crate::replen_app::adapter::{Adapter, AppError};
use crate::replen_app::artifact::ArtifactStore;

/// The actions the desktop adapter offers a target.
///
/// It is a closed set, and that is the point: "a target declares the actions it
/// allows" and a generic bridge that could call anything is a foot-gun. Each one
/// has a postcondition this module can evaluate, so an action that cannot be
/// checked is not offered.
pub const DECLARED_ACTIONS: &[&str] = &["click", "focus", "point", "set_text"];

/// The observations the desktop adapter produces.
pub const DECLARED_OBSERVATIONS: &[&str] = &["screenshot", "ui_tree"];

/// How deep a tree walk goes before it is cut.
pub const MAX_DEPTH: u32 = 8;

/// How many nodes one read returns before it is cut.
pub const MAX_NODES: usize = 500;

/// Why a session bus could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusError {
    /// The target publishes no accessibility tree.
    ///
    /// It is not an empty tree: a canvas or a custom-drawn viewport is one node
    /// with nothing under it, and the caller must fall back to pixels.
    NoTree {
        /// The target.
        app: String,
        /// Why, in the bus's words.
        reason: String,
    },
    /// The bus has no such application.
    UnknownApplication {
        /// The target.
        app: String,
    },
    /// The bus has no such node.
    UnknownNode {
        /// The target.
        app: String,
        /// The reference the caller used.
        path: String,
    },
    /// The element does not carry the action.
    NoAction {
        /// The target.
        app: String,
        /// The reference.
        path: String,
        /// The action.
        action: String,
    },
    /// The bus itself failed.
    Failed {
        /// What the bus was doing.
        doing: String,
        /// The bus's own words.
        reason: String,
    },
}

impl fmt::Display for BusError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTree { app, reason } => {
                write!(formatter, "`{app}` publishes no tree: {reason}")
            }
            Self::UnknownApplication { app } => {
                write!(formatter, "`{app}` is not on this session bus")
            }
            Self::UnknownNode { app, path } => {
                write!(formatter, "`{app}` has no node `{path}`")
            }
            Self::NoAction { app, path, action } => write!(
                formatter,
                "`{path}` in `{app}` does not carry `{action}`: it offers no such action"
            ),
            Self::Failed { doing, reason } => write!(formatter, "{doing}: {reason}"),
        }
    }
}

impl std::error::Error for BusError {}

/// One application as the bus lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusApp {
    /// The bus's name for the application, which is the target name.
    pub app: String,
    /// Its human name.
    pub name: String,
}

/// One accessibility node, as the bus reports it.
///
/// The field set is AT-SPI's: a path (the `ref`), a role, an accessible name,
/// the states it is in, the actions it exports and its children. `text` is the
/// value a text field holds, which is what a `set_text` postcondition checks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusNode {
    /// The stable reference.
    pub path: String,
    /// The role: `push button`, `password text`, `canvas`, ...
    pub role: String,
    /// The accessible name.
    pub name: String,
    /// The states it is in.
    #[serde(default)]
    pub states: Vec<String>,
    /// The actions it exports.
    #[serde(default)]
    pub actions: Vec<String>,
    /// The value a text field holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The children.
    #[serde(default)]
    pub children: Vec<Self>,
}

/// The AT-SPI client, as an adapter needs it.
///
/// Every method is one D-Bus round trip in the live tier and one recorded
/// exchange in the gate. Nothing here waits: [`Bus::wait`] is the bus's own event
/// source, and a bus with none refuses instead of polling.
pub trait Bus: Send + Sync {
    /// Every application the session bus can see.
    ///
    /// # Errors
    ///
    /// [`BusError::Failed`] when the bus cannot be reached: "no applications"
    /// and "no way to ask" are different answers.
    fn applications(&self) -> Result<Vec<BusApp>, BusError>;

    /// One application's tree, as the bus reports it.
    ///
    /// # Errors
    ///
    /// [`BusError::NoTree`] when the application publishes none, and
    /// [`BusError::UnknownApplication`] when it is not there.
    fn tree(&self, app: &str) -> Result<BusNode, BusError>;

    /// Deliver one element action.
    ///
    /// # Errors
    ///
    /// [`BusError::NoAction`] when the element does not carry it.
    fn invoke(&self, app: &str, path: &str, action: &str) -> Result<(), BusError>;

    /// Synthesise input at a point.
    ///
    /// # Errors
    ///
    /// [`BusError::Failed`] when the synthesis fails.
    fn point(&self, app: &str, x: i32, y: i32) -> Result<(), BusError>;

    /// A picture of the application.
    ///
    /// # Errors
    ///
    /// [`BusError::Failed`] when the capture fails.
    fn screenshot(&self, app: &str) -> Result<Vec<u8>, BusError>;

    /// The application's replayable state, as a tree.
    ///
    /// It is the tree rather than a blob on purpose. A bus that answered bytes
    /// would decide whether a password value reaches the artifact file, and a
    /// bus author cannot be trusted to remember that: the adapter is the one
    /// place that redacts, and it can only redact a shape it can walk.
    ///
    /// # Errors
    ///
    /// [`BusError::Failed`] when the state cannot be read.
    fn snapshot(&self, app: &str) -> Result<BusNode, BusError>;

    /// Wait on the bus's event source for `predicate`, up to `remaining_ms`.
    ///
    /// # Redaction
    ///
    /// The comparison must run against a tree that has been through
    /// [`redact`]: a `predicate` is caller input, so a predicate compared
    /// against a raw name answers whether a guessed password is on screen - an
    /// oracle. `CassetteBus` does this; a live AT-SPI implementation must too,
    /// and `docs/app-adapter.md` records that obligation as an open gap because
    /// the adapter cannot enforce it from its side.
    ///
    /// # Errors
    ///
    /// [`BusError::Failed`] when the bus has no event source to wait on.
    fn wait(&self, app: &str, predicate: &Predicate, remaining_ms: u64) -> Result<bool, BusError>;
}

/// The desktop adapter: AT-SPI over [`Bus`], artifacts over [`ArtifactStore`].
pub struct DesktopAdapter {
    bus: Arc<dyn Bus>,
    store: ArtifactStore,
}

impl DesktopAdapter {
    /// An adapter over `bus`, writing its artifacts through `store`.
    #[must_use]
    pub fn new(bus: Arc<dyn Bus>, store: ArtifactStore) -> Self {
        Self { bus, store }
    }

    /// The bus this adapter drives.
    #[must_use]
    pub fn bus(&self) -> &Arc<dyn Bus> {
        &self.bus
    }

    /// The target's tree as the protocol's nodes, bounded and redacted.
    ///
    /// The redaction is [`convert`]'s, not this function's: it derives the safe
    /// name before it compares a `filter`, so the filter cannot read a secret
    /// even from a raw tree. Redacting here as well would hide that ordering
    /// behind a second guarantee, and a defect masked by a belt is a defect
    /// nobody tests - which is exactly how the filter oracle survived a round.
    fn read_tree(&self, target: &str, params: &AppInspect) -> Result<AppTree, AppError> {
        let root = match self.bus.tree(target) {
            Ok(root) => root,
            Err(BusError::NoTree { reason, .. }) => return Ok(AppTree::absent(target, reason)),
            Err(error) => return Err(AppError::failed(target, error.to_string())),
        };
        let depth = params.depth.unwrap_or(MAX_DEPTH);
        let mut budget = MAX_NODES;
        let mut truncated = false;
        let nodes = convert(
            &root,
            depth,
            params.filter.as_deref(),
            &mut budget,
            &mut truncated,
        );
        Ok(AppTree {
            target: target.to_owned(),
            level: Coupling::Tree,
            nodes,
            truncated,
            absent: None,
            fallback: None,
        })
    }

    /// The node a `path` names, if the tree still holds it.
    fn find<'a>(root: &'a BusNode, path: &str) -> Option<&'a BusNode> {
        if root.path == path {
            return Some(root);
        }
        root.children
            .iter()
            .find_map(|child| Self::find(child, path))
    }

    /// The digest of a tree, so "the target changed" is a number.
    ///
    /// It hashes the **redacted** tree, and that is defence in depth rather than
    /// a leak being closed: the hex never leaves the adapter, because the only
    /// thing a caller sees of it is the postcondition's `changed` or `unchanged`.
    /// Hashing the raw tree would put a confirmation of a guessed password one
    /// refactor away from being reported, and the cost of not doing it - a change
    /// confined to a secret reads as "the target did not change" - is the safe
    /// direction.
    fn digest(root: &BusNode) -> Result<String, AppError> {
        let mut root = root.clone();
        redact(&mut root);
        let bytes = serde_json::to_vec(&root)
            .map_err(|error| AppError::failed(&root.path, error.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

/// Replace every secret-bearing name and value with the placeholder, in place.
///
/// **This is the redactor for everything that reports a raw [`BusNode`]**: the
/// snapshot's bytes, the postcondition's `expect` and `observed`, and the digest.
/// The rule the item states - a password field is redacted by role before any
/// log, event or model turn - is only true if every path that reports a tree
/// passes through a redaction, so the paths are those three plus two that do not
/// call this function and must not need to:
///
/// - **the `inspect` path and the `ui_tree` observation**, where the tree walk
///   derives the safe name itself before it compares a `filter`. That ordering
///   is why the filter cannot be an oracle, and it is inside `convert` rather
///   than at its call site so no caller can get it wrong;
/// - **a `wait_for` predicate**, which is the bus's comparison and is recorded
///   as an open gap in `docs/app-adapter.md`.
///
/// A path that serialised a raw [`BusNode`] without this is the defect the
/// function exists to make impossible, which is why the snapshot's bytes are
/// built here and not by the bus.
///
/// `text` is redacted with `name` because a text entry's value is the secret: the
/// name is what the accessibility tree publishes and the text is what the widget
/// holds, and a redaction that kept either one leaked the password.
pub fn redact(node: &mut BusNode) {
    if is_secret_role(&node.role) {
        REDACTED.clone_into(&mut node.name);
        if node.text.is_some() {
            node.text = Some(REDACTED.to_owned());
        }
    }
    for child in &mut node.children {
        redact(child);
    }
}

/// One bus node and its children as protocol nodes, cut at `depth` and `budget`.
///
/// **The safe name is derived before the filter reads the node**, and the
/// derivation lives here rather than at the call site. A `filter` is caller
/// input, so a filter compared against a raw name is an oracle: `filter:
/// "hunter2"` would answer whether that password is on screen. Doing the
/// derivation inside this function means there is no ordering a caller can get
/// wrong - a caller that forgot to redact would still not be able to probe a
/// secret through the filter.
///
/// The `redacted` flag is read from the role rather than from the name, so a node
/// whose name happens to be the placeholder is not mistaken for a secret and a
/// secret whose name was redacted is never reported as plain.
fn convert(
    node: &BusNode,
    depth: u32,
    filter: Option<&str>,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<AppNode> {
    if *budget == 0 {
        *truncated = true;
        return Vec::new();
    }
    let redacted = is_secret_role(&node.role);
    let name = if redacted {
        REDACTED.to_owned()
    } else {
        node.name.clone()
    };
    let matches = filter.is_none_or(|needle| {
        node.role.contains(needle) || name.contains(needle) || node.path == needle
    });
    if !matches {
        // A filtered read still walks: the match may be deeper.
        let mut found = Vec::new();
        for child in &node.children {
            found.extend(convert(
                child,
                depth.saturating_sub(1),
                filter,
                budget,
                truncated,
            ));
        }
        return found;
    }
    *budget -= 1;
    let children = if depth == 0 {
        if !node.children.is_empty() {
            *truncated = true;
        }
        Vec::new()
    } else {
        let mut children = Vec::new();
        for child in &node.children {
            children.extend(convert(child, depth - 1, None, budget, truncated));
        }
        children
    };
    vec![AppNode {
        node: node.path.clone(),
        role: node.role.clone(),
        name,
        states: node.states.clone(),
        actions: node.actions.clone(),
        redacted,
        children,
    }]
}

impl Adapter for DesktopAdapter {
    fn hello(&self) -> AppHello {
        AppHello {
            name: String::from("desktop"),
            version: String::from(env!("CARGO_PKG_VERSION")),
            kind: String::from("desktop"),
            capabilities: vec![
                String::from("act"),
                String::from("inspect"),
                String::from("observe"),
                String::from("snapshot"),
                String::from("wait_for"),
            ],
            step_mode: StepMode::Realtime,
            profile: None,
        }
    }

    fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
        let applications = self
            .bus
            .applications()
            .map_err(|error| AppError::failed("desktop", error.to_string()))?;
        let mut targets: Vec<AppTarget> = applications
            .into_iter()
            .map(|application| AppTarget {
                target: application.app,
                kind: String::from("desktop"),
                step_mode: StepMode::Realtime,
                capabilities: self.hello().capabilities,
            })
            .collect();
        // Name order, because a bus lists its applications in whatever order it
        // likes and two runs of the same workspace must answer the same list.
        targets.sort_by(|left, right| left.target.cmp(&right.target));
        Ok(targets)
    }

    fn describe(&self, target: &str) -> Result<AppDescribed, AppError> {
        Ok(AppDescribed {
            target: target.to_owned(),
            hello: self.hello(),
            actions: DECLARED_ACTIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            observations: DECLARED_OBSERVATIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            // A target that declares no permission is a target nobody may
            // drive, so `app.control` is always the first word here.
            permissions: vec![String::from(CONTROL_ACTION)],
        })
    }

    fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
        self.read_tree(&params.target, params)
    }

    fn act(&self, params: &AppAct) -> Result<AppActed, AppError> {
        let target = params.target.as_str();
        let path = params
            .args
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // A point is i32 because XTEST takes i32, and a coordinate outside that
        // range is not a point on any screen: the conversion refuses rather than
        // wrapping.
        let point = match (
            params.args.get("x").and_then(Value::as_i64),
            params.args.get("y").and_then(Value::as_i64),
        ) {
            (Some(x), Some(y)) => match (i32::try_from(x), i32::try_from(y)) {
                (Ok(x), Ok(y)) => Some((x, y)),
                _ => {
                    return Err(AppError::invalid(
                        "args",
                        "`x` and `y` are screen coordinates and must fit a 32-bit integer",
                    ));
                }
            },
            _ => None,
        };
        if path.is_none() && point.is_none() {
            return Err(AppError::invalid(
                "args",
                "an action names a `path` (the element) or an `x` and `y` (the point)",
            ));
        }
        // The tree before the action, so "did anything change" is a number
        // rather than an impression. A target with no tree has no digest, and
        // the coordinate fallback is the only route it offers.
        let before = match self.bus.tree(target) {
            Ok(root) => Some(Self::digest(&root)?),
            Err(BusError::NoTree { .. }) => None,
            Err(error) => return Err(AppError::failed(target, error.to_string())),
        };

        let via = match (path.as_deref(), point) {
            (Some(_), _) if params.action == "point" => {
                return Err(AppError::invalid(
                    "args",
                    "`point` is the coordinate fallback: it takes `x` and `y`, not a `path`",
                ));
            }
            (Some(path), point) => {
                match self.bus.invoke(target, path, &params.action) {
                    Ok(()) => ActVia::Element,
                    Err(BusError::NoAction { .. }) => match point {
                        // The element carries no such action, and the caller
                        // named a point: the fallback is the point, and the
                        // answer says so.
                        Some((x, y)) => {
                            self.bus
                                .point(target, x, y)
                                .map_err(|error| AppError::failed(target, error.to_string()))?;
                            ActVia::Coordinates
                        }
                        None => {
                            return Err(AppError::UndeclaredAction {
                                target: target.to_owned(),
                                action: params.action.clone(),
                                declared: DECLARED_ACTIONS
                                    .iter()
                                    .map(|name| (*name).to_owned())
                                    .collect(),
                            });
                        }
                    },
                    Err(error) => return Err(AppError::failed(target, error.to_string())),
                }
            }
            (None, Some((x, y))) => {
                self.bus
                    .point(target, x, y)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                ActVia::Coordinates
            }
            (None, None) => {
                return Err(AppError::invalid(
                    "args",
                    "an action names a `path` (the element) or an `x` and `y` (the point)",
                ));
            }
        };

        let after = match self.bus.tree(target) {
            Ok(root) => Some(root),
            Err(BusError::NoTree { .. }) => None,
            Err(error) => return Err(AppError::failed(target, error.to_string())),
        };
        let post = Self::postcondition(params, path.as_deref(), after.as_ref(), before.as_deref())?;
        Ok(AppActed {
            target: target.to_owned(),
            action: params.action.clone(),
            // `ok` is the postcondition and nothing else. A handler that set it
            // from its own optimism would be the defect the mutation in
            // `crates/replen-app/tests` exists to catch.
            ok: post.satisfied,
            via,
            post,
        })
    }

    fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError> {
        let target = params.target.as_str();
        match params.what {
            Observation::Screenshot => {
                let bytes = self
                    .bus
                    .screenshot(target)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                let artifact = self.store.write(
                    "screenshot",
                    &format!("{target}.png"),
                    "image/png",
                    &bytes,
                )?;
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Pixels,
                    artifact: Some(artifact),
                    value: None,
                })
            }
            Observation::UiTree => {
                let tree = self.read_tree(target, &AppInspect::default())?;
                let value = serde_json::to_value(&tree)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: tree.level,
                    artifact: None,
                    value: Some(value),
                })
            }
            Observation::Console | Observation::Network | Observation::Dom | Observation::Trace => {
                Err(AppError::Unsupported {
                    target: target.to_owned(),
                    verb: params.what.as_str().to_owned(),
                    capabilities: DECLARED_OBSERVATIONS
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect(),
                })
            }
        }
    }

    fn step(&self, params: &AppStep) -> Result<AppStepped, AppError> {
        Err(AppError::NotSteppable {
            target: params.target.clone(),
            step_mode: StepMode::Realtime,
        })
    }

    fn snapshot(&self, params: &AppSnapshot) -> Result<AppSnapshotTaken, AppError> {
        let target = params.target.as_str();
        let mut root = self
            .bus
            .snapshot(target)
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        // Before the bytes exist, not after: a password value that reached the
        // artifact file has already reached a log, an event and a model turn.
        redact(&mut root);
        let bytes = serde_json::to_vec(&root)
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        let artifact = self.store.write(
            "snapshot",
            &format!("{target}.snapshot.json"),
            "application/json",
            &bytes,
        )?;
        Ok(AppSnapshotTaken {
            target: target.to_owned(),
            artifact,
        })
    }

    fn wait_for(&self, params: &AppWaitFor) -> Result<AppWaited, AppError> {
        let target = params.target.as_str();
        let satisfied = self
            .bus
            .wait(target, &params.predicate, params.deadline_ms)
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        Ok(AppWaited {
            target: target.to_owned(),
            satisfied,
            waited_ms: 0,
            level: Coupling::Tree,
        })
    }
}

impl DesktopAdapter {
    /// The postcondition one action claims, evaluated against the tree after it.
    ///
    /// Every action the adapter offers has one, and the mapping is here rather
    /// than in the caller because only the adapter knows what its action is
    /// supposed to have changed. A postcondition that cannot be evaluated is a
    /// `false`, never an assumption: an action delivered to a window that had
    /// already closed is exactly the case this exists to report.
    fn postcondition(
        params: &AppAct,
        path: Option<&str>,
        after: Option<&BusNode>,
        before_digest: Option<&str>,
    ) -> Result<AppPostcondition, AppError> {
        let node = path.and_then(|path| after.and_then(|root| Self::find(root, path)));
        match params.action.as_str() {
            "set_text" => {
                let expect = params
                    .args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        AppError::invalid("args", "`set_text` takes the `text` to write")
                    })?;
                // The comparison is on the truth; the report is not. A
                // `set_text` into a password field is a legitimate action, and
                // its answer must not carry the value back out - and that
                // includes `expect`, which is the caller's own text and is
                // usually the secret itself. The caller learns whether it worked
                // from `satisfied`, which is the part it needs.
                let held = node.and_then(|node| node.text.clone()).unwrap_or_default();
                let satisfied = held == expect;
                let secret = node.is_some_and(|node| is_secret_role(&node.role));
                let (expect, observed) = if secret {
                    (REDACTED.to_owned(), REDACTED.to_owned())
                } else {
                    (expect.to_owned(), held)
                };
                Ok(AppPostcondition {
                    check: String::from("value"),
                    expect,
                    satisfied,
                    observed,
                    waited_ms: 0,
                })
            }
            "click" | "focus" => {
                let want = if params.action == "focus" {
                    "focused"
                } else {
                    "pressed"
                };
                let observed = node.map_or_else(String::new, |node| node.states.join(" "));
                Ok(AppPostcondition {
                    check: String::from("state"),
                    expect: want.to_owned(),
                    satisfied: observed.split_whitespace().any(|state| state == want),
                    observed,
                    waited_ms: 0,
                })
            }
            _ => {
                let after_digest = match after {
                    Some(root) => Some(Self::digest(root)?),
                    None => None,
                };
                let changed = match (before_digest, after_digest.as_deref()) {
                    (Some(before), Some(after)) => before != after,
                    _ => false,
                };
                Ok(AppPostcondition {
                    check: String::from("digest"),
                    expect: String::from("changed"),
                    observed: if changed {
                        String::from("changed")
                    } else {
                        String::from("unchanged")
                    },
                    satisfied: changed,
                    waited_ms: 0,
                })
            }
        }
    }
}

/// A bus that is not there, for a daemon with no session.
///
/// `targets` answers [`BusError::Failed`] rather than an empty list, so a client
/// that asks learns the difference between "no applications" and "no bus".
pub struct NoBus;

impl Bus for NoBus {
    fn applications(&self) -> Result<Vec<BusApp>, BusError> {
        Err(BusError::Failed {
            doing: String::from("reading the session bus"),
            reason: String::from("this daemon was started with no AT-SPI bus"),
        })
    }

    fn tree(&self, app: &str) -> Result<BusNode, BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }

    fn invoke(&self, app: &str, _path: &str, _action: &str) -> Result<(), BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }

    fn point(&self, app: &str, _x: i32, _y: i32) -> Result<(), BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }

    fn screenshot(&self, app: &str) -> Result<Vec<u8>, BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }

    fn snapshot(&self, app: &str) -> Result<BusNode, BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }

    fn wait(
        &self,
        app: &str,
        _predicate: &Predicate,
        _remaining_ms: u64,
    ) -> Result<bool, BusError> {
        Err(BusError::UnknownApplication {
            app: app.to_owned(),
        })
    }
}
