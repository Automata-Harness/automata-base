//! The game-engine adapter: a typed command surface over a scene graph.
//!
//! The third adapter for the protocol `A6.31` designed, and the one that fits
//! this harness best. A desktop is a vision problem at the edges - AT-SPI sees a
//! custom-drawn viewport as one node - but an engine already holds its world as
//! data: every entity, every component, every value. So the adapter is a typed
//! query and command surface, not a screen.
//!
//! # What it speaks
//!
//! [`Bridge`] is the engine's own bridge, behind a seam a test can stand in: the
//! shape Unreal's Remote Control, Unity's ML-Agents socket and a custom engine's
//! command bus all take. The adapter above it is ordinary code, so the offline
//! gate runs it against [`HeadlessEngine`] with no GPU, no editor and no window -
//! the same way the desktop adapter runs against a recorded bus.
//!
//! # The six rules this module is where they are enforced
//!
//! - **`step`, not wall clock.** [`Bridge::info`] reports the mode; a steppable
//!   target answers [`Adapter::step`] with the tick it reached and the digest of
//!   the world at it, so an agent turn of seconds cannot lose the world. A
//!   realtime-only engine says [`StepMode::Realtime`], refuses `step` naming the
//!   mode, and refuses `snapshot` because a flow that cannot be advanced cannot
//!   be replayed. The refusal is how the flow is marked non-reproducible.
//! - **`inspect` is the scene.** A bounded walk over the level, its entities, their
//!   components and their fields - [`scene::render`], never pixels.
//! - **`act` is a typed command.** [`EngineCommand`] is a closed enum, and a
//!   caller's named arguments are parsed into it and checked against the
//!   project's [`EngineSchema`] before the bridge sees anything. There is no
//!   arbitrary reflection: `set_component` names an existing component and an
//!   existing field of the declared type, and a field that is not in the schema
//!   is refused by name.
//! - **Every `act` answers a postcondition**, and `ok` is that postcondition and
//!   nothing else. The check is computed from the world **after** the command,
//!   which is what makes a command that the engine accepted and did not apply
//!   answer `ok: false`.
//! - **`observe` answers the engine's own tree.** The menu and HUD tree is the
//!   bridge's `ui`, a screenshot is an artifact of record or a canvas fallback,
//!   and a trace is the last [`TRACE_TICKS`] ticks, each with the commands
//!   delivered before it. A trace row holds **no digest**: the comparable one is
//!   `app.step`'s `{ tick, digest }` and the recording's `digests`, both computed
//!   by this adapter over the world it read, with this crate's redaction and
//!   canonical order. [`scene::TraceRow`] states why a second, bridge-side number
//!   would be worse than none.
//! - **`snapshot` writes a replayable artifact.** Redacted before its bytes
//!   exist, with the tick, the timestep, the seed and the generator's state in
//!   it, so [`recording::replay`] can resume the world and compare digests.
//!
//! # Permissions
//!
//! `app.control` is the class every adapter is gated on today, and
//! [`ENGINE_ACTION`] (`engine.control`) is the class this surface needs: a
//! per-project action allowlist, which is the schema's `actions`. The allowlist
//! half is implemented and tested here; the class half has **no row** in
//! `crates/automata-permissions/src/action.rs`, so the broker answers "not an action"
//! and the surface is deny-only. `docs/app-adapter.md` records it under "Open
//! gaps" rather than inventing a permission, and reusing `app.control` for it was
//! refused on purpose: a policy written to allow a desktop must not silently
//! allow a game engine to be driven.
//!
//! # What this adapter must not do
//!
//! No screenshot-first loop, no realtime assumption, no arbitrary-reflection
//! bridge, no unlisted action, and no claim of replay where the simulation is not
//! deterministic - the tolerance is stated in `docs/app-adapter.md` and in
//! [`recording::EXACT_TOLERANCE`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use automata_proto::Value;
use automata_proto::app::{
    ActVia, AppAct, AppActed, AppDescribed, AppHello, AppInspect, AppNode, AppObserve, AppObserved,
    AppPostcondition, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree,
    AppWaitFor, AppWaited, Coupling, Observation, PredicateOn, StepMode,
};
use serde::{Deserialize, Serialize};

use crate::CONTROL_ACTION;
use crate::adapter::{Adapter, AppError};
use crate::artifact::ArtifactStore;
use crate::engine::scene::{
    FieldType, FieldValue, MAX_DEPTH, World, digest, field, is_secret_field, redact, redact_tree,
    render,
};

pub mod headless;
pub mod recording;
pub mod scene;

pub use headless::HeadlessEngine;
pub use recording::{Entry, Recording, RecordingError, ReplayReport, replay};
pub use scene::{Component, Dialogue, Entity, TraceRow};

/// The permission class driving a game engine needs, by name.
///
/// It is narrower than `app.control` on purpose: the surface exposes a closed
/// action set, and a project's own allowlist says which of those words it
/// permits. The class has no row in the closed action set yet, so a policy cannot
/// grant it - see the module docs.
pub const ENGINE_ACTION: &str = "engine.control";

/// The actions this adapter offers, before a project narrows them.
///
/// The item's four, and the set is closed: a command that cannot be checked is
/// not offered, and a project's [`EngineSchema`] may allow fewer but never more.
/// Sorted, because `describe` answers a list a caller reads.
pub const DECLARED_ACTIONS: &[&str] = &["say", "set_component", "set_input", "spawn"];

/// The observations this adapter produces.
pub const DECLARED_OBSERVATIONS: &[&str] = &["screenshot", "trace", "ui_tree"];

/// How many ticks one `trace` observation returns.
///
/// `app.observe` names what to observe and nothing else, so the bound is the
/// adapter's: a trace is a record for a reader, and a caller that wants more asks
/// again after stepping.
pub const TRACE_TICKS: usize = 32;

/// What an engine bridge is, and how its world advances.
///
/// `hello` cannot fail in the protocol, so this cannot either: a bridge that is
/// not connected answers [`BridgeError::NoScene`] at the first verb that reads
/// state, which is a refusal rather than an empty world.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineInfo {
    /// The target's name: the project this bridge drives.
    pub target: String,
    /// The engine, by name: `godot`, `unity`, `unreal`, or a project's own.
    pub engine: String,
    /// The engine's version.
    pub version: String,
    /// How the world advances.
    pub step_mode: StepMode,
    /// The fixed timestep in milliseconds, or zero for a realtime-only engine.
    pub timestep_ms: u32,
}

/// What one project declares: the actions it allows, and the components,
/// fields, axes and dialogue lines a command may name.
///
/// It is the per-project half of `engine.control`. The adapter validates against
/// it before the bridge is asked, and the bridge validates again - one is the
/// boundary and the other is the engine's own defence, but the allowlist is what
/// makes "no unlisted action" true rather than hoped for.
///
/// It is serialisable because it is also the shape a bridge answers with:
/// `examples/engine-adapter` sends these member names, and the Rust type is the
/// one owner of them. A bridge that spelled a field differently would be a second
/// vocabulary one layer down, which is the defect this crate's module docs refuse.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineSchema {
    /// The action words this project allows, a subset of [`DECLARED_ACTIONS`].
    pub actions: Vec<String>,
    /// The components the project declares, by name, with each field's type.
    pub components: BTreeMap<String, BTreeMap<String, FieldType>>,
    /// The input axes a command may set.
    pub axes: Vec<String>,
    /// The dialogue lines a command may trigger.
    pub lines: Vec<String>,
}

impl EngineSchema {
    /// The actions this project allows, in [`DECLARED_ACTIONS`] order.
    ///
    /// A word the schema names that the adapter does not implement is dropped,
    /// so a project cannot widen the surface by declaring one.
    #[must_use]
    pub fn allowed(&self) -> Vec<String> {
        DECLARED_ACTIONS
            .iter()
            .filter(|name| self.actions.iter().any(|allowed| allowed == *name))
            .map(|name| (*name).to_owned())
            .collect()
    }

    /// The fields one component declares, or nothing when it declares none.
    #[must_use]
    pub fn component(&self, name: &str) -> Option<&BTreeMap<String, FieldType>> {
        self.components.get(name)
    }
}

/// One typed command, after a caller's named arguments have been parsed.
///
/// The enum is the closed set. A bridge receives this rather than a map of
/// strings, which is what makes "no arbitrary reflection" a fact about the types
/// instead of a rule a bridge author has to remember.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineCommand {
    /// Add an entity to the scene.
    Spawn {
        /// The tag the new entity carries.
        tag: String,
        /// Its id, which must be unique in the scene.
        name: String,
        /// Its x position.
        x: i64,
        /// Its y position.
        y: i64,
    },
    /// Set one existing field of one existing component.
    SetComponent {
        /// The entity.
        entity: String,
        /// The component.
        component: String,
        /// The field.
        field: String,
        /// The value, whose type the field declares.
        value: FieldValue,
    },
    /// Set an input axis, in thousandths of a unit.
    SetInput {
        /// The axis.
        axis: String,
        /// Its value, from `-1000` to `1000`.
        value: i64,
    },
    /// Trigger a dialogue line.
    Say {
        /// The line.
        line: String,
    },
}

impl EngineCommand {
    /// The command as a trace row carries it: its name and its subject, never a
    /// value.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            EngineCommand::Spawn { tag, name, .. } => format!("spawn {tag} {name}"),
            EngineCommand::SetComponent {
                entity,
                component,
                field,
                ..
            } => format!("set_component {entity} {component}.{field}"),
            EngineCommand::SetInput { axis, .. } => format!("set_input {axis}"),
            EngineCommand::Say { line } => format!("say {line}"),
        }
    }
}

/// Why an engine bridge could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    /// No level is loaded, so there is no scene to read.
    ///
    /// It is not an empty scene: a world with no entities is a level that is
    /// loaded and empty, and the caller must be able to tell them apart.
    NoScene {
        /// Why, in the bridge's words.
        reason: String,
    },
    /// The engine refused the command.
    Refused {
        /// The command, as [`EngineCommand::render`] spells it.
        command: String,
        /// The engine's own sentence.
        reason: String,
    },
    /// The bridge ran and failed.
    Failed {
        /// What it was doing.
        doing: String,
        /// The bridge's own words.
        reason: String,
    },
}

impl fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BridgeError::NoScene { reason } => write!(formatter, "no level is loaded: {reason}"),
            BridgeError::Refused { command, reason } => {
                write!(formatter, "the engine refused `{command}`: {reason}")
            }
            BridgeError::Failed { doing, reason } => write!(formatter, "{doing}: {reason}"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// The engine's own bridge, as an adapter needs it.
///
/// Every method is one message in the live tier and one in-memory answer in the
/// gate. Nothing here waits: a paused engine cannot change while a caller waits,
/// so [`Adapter::wait_for`] evaluates once instead of polling.
pub trait Bridge: Send + Sync {
    /// What this bridge drives, and how its world advances.
    fn info(&self) -> EngineInfo;

    /// The actions, components, fields, axes and lines this project declares.
    fn schema(&self) -> EngineSchema;

    /// The scene as it is now.
    ///
    /// # Errors
    ///
    /// [`BridgeError::NoScene`] when no level is loaded, and
    /// [`BridgeError::Failed`] when the bridge cannot read it.
    fn world(&self) -> Result<World, BridgeError>;

    /// The engine's own menu and HUD tree, as the protocol's nodes.
    ///
    /// It answers [`AppNode`] rather than a private shape
    /// because a `Control` tree is the same fact an accessibility tree is, and a
    /// second node type would be a second vocabulary one layer down. The adapter
    /// redacts a secret role before it reports the tree, so a bridge that left a
    /// password field's name in place still cannot leak it.
    ///
    /// # Errors
    ///
    /// [`BridgeError::NoScene`] when no level is loaded, and
    /// [`BridgeError::Failed`] when the tree cannot be read.
    fn ui(&self) -> Result<AppNode, BridgeError>;

    /// Deliver one typed command.
    ///
    /// # Errors
    ///
    /// [`BridgeError::Refused`] when the engine declines it - an entity that is
    /// not there, a value of the wrong type - and [`BridgeError::Failed`] when
    /// the engine fails while applying it.
    fn command(&self, command: &EngineCommand) -> Result<(), BridgeError>;

    /// Advance the world by `ticks` fixed steps.
    ///
    /// # Errors
    ///
    /// [`BridgeError::NoScene`] when no level is loaded, and
    /// [`BridgeError::Failed`] when the step cannot be taken.
    fn advance(&self, ticks: u32) -> Result<(), BridgeError>;

    /// The last `ticks` ticks the engine recorded.
    ///
    /// # Errors
    ///
    /// [`BridgeError::Failed`] when the engine keeps no trace.
    fn trace(&self, ticks: usize) -> Result<Vec<TraceRow>, BridgeError>;

    /// A picture of the frame, for a record or a canvas fallback.
    ///
    /// # Errors
    ///
    /// [`BridgeError::Failed`] when the capture fails.
    fn screenshot(&self) -> Result<Vec<u8>, BridgeError>;
}

/// The game-engine adapter: a typed surface over [`Bridge`], artifacts over
/// [`ArtifactStore`].
pub struct EngineAdapter {
    bridge: Arc<dyn Bridge>,
    store: ArtifactStore,
}

impl EngineAdapter {
    /// An adapter over `bridge`, writing its artifacts through `store`.
    #[must_use]
    pub fn new(bridge: Arc<dyn Bridge>, store: ArtifactStore) -> Self {
        Self { bridge, store }
    }

    /// The bridge this adapter drives.
    #[must_use]
    pub fn bridge(&self) -> &Arc<dyn Bridge> {
        &self.bridge
    }

    /// The capability words this adapter declares for the bridge's mode.
    ///
    /// A realtime-only target does not declare `step` or `snapshot`, because a
    /// verb a target cannot honour must not appear in the set a caller reads.
    fn capabilities(&self) -> Vec<String> {
        let mut words = vec![
            String::from("act"),
            String::from("inspect"),
            String::from("observe"),
        ];
        if self.bridge.info().step_mode.steppable() {
            words.push(String::from("snapshot"));
            words.push(String::from("step"));
        }
        words
    }

    /// The world, or the adapter's refusal.
    fn world(&self, target: &str) -> Result<World, AppError> {
        self.bridge
            .world()
            .map_err(|error| AppError::failed(target, error.to_string()))
    }
}

/// Parse and check one command against the project's schema.
///
/// This is the typed half of `act`: everything a caller can name is checked here,
/// before the bridge sees a message, so an unlisted component, an unknown field, a
/// value of the wrong type and a write to a credential are all
/// `protocol.invalid_params` rather than a bridge's discretion.
fn parse_command(params: &AppAct, schema: &EngineSchema) -> Result<EngineCommand, AppError> {
    match params.action.as_str() {
        "spawn" => spawn_command(&params.args),
        "set_component" => component_command(&params.args, schema),
        "set_input" => input_command(&params.args, schema),
        "say" => say_command(&params.args, schema),
        other => Err(AppError::UndeclaredAction {
            target: params.target.clone(),
            action: other.to_owned(),
            declared: schema.allowed(),
        }),
    }
}

/// A `spawn`: a tag, a unique id and an optional position.
fn spawn_command(args: &BTreeMap<String, Value>) -> Result<EngineCommand, AppError> {
    let tag = arg_str(args, "tag")?;
    let name = arg_str(args, "name")?;
    if tag.is_empty() || name.is_empty() {
        return Err(AppError::invalid(
            "args",
            "`tag` and `name` must each name something",
        ));
    }
    if name.contains('/') || name.contains('=') {
        return Err(AppError::invalid(
            "args",
            "`name` is an entity id and a node path component: it may not carry `/` or `=`",
        ));
    }
    Ok(EngineCommand::Spawn {
        tag: tag.to_owned(),
        name: name.to_owned(),
        x: optional_int(args, "x")?,
        y: optional_int(args, "y")?,
    })
}

/// A `set_component`: an existing component, an existing field of the declared
/// type, and a value that is not a credential.
fn component_command(
    args: &BTreeMap<String, Value>,
    schema: &EngineSchema,
) -> Result<EngineCommand, AppError> {
    let entity = arg_str(args, "entity")?;
    let component = arg_str(args, "component")?;
    let name = arg_str(args, "field")?;
    if is_secret_field(component, name) {
        return Err(AppError::invalid(
            "args",
            format!(
                "`{component}.{name}` is secret-bearing: the bridge reads no credential and writes none"
            ),
        ));
    }
    let declared = schema.component(component).ok_or_else(|| {
        AppError::invalid(
            "args",
            format!(
                "`{component}` is not a component this project declares: it declares {}",
                list(schema.components.keys().map(String::as_str))
            ),
        )
    })?;
    let field_type = declared.get(name).ok_or_else(|| {
        AppError::invalid(
            "args",
            format!(
                "`{name}` is not a field of `{component}`: it declares {}",
                list(declared.keys().map(String::as_str))
            ),
        )
    })?;
    let value = args.get("value").and_then(field_value).ok_or_else(|| {
        AppError::invalid(
            "args",
            "`value` is required and must be a whole number, a boolean or a string",
        )
    })?;
    if !field_type.accepts(&value) {
        return Err(AppError::invalid(
            "args",
            format!(
                "`{component}.{name}` is `{}`, and `{}` is not one",
                field_type.as_str(),
                value.type_word()
            ),
        ));
    }
    Ok(EngineCommand::SetComponent {
        entity: entity.to_owned(),
        component: component.to_owned(),
        field: name.to_owned(),
        value,
    })
}

/// A `set_input`: a declared axis and a value in thousandths.
fn input_command(
    args: &BTreeMap<String, Value>,
    schema: &EngineSchema,
) -> Result<EngineCommand, AppError> {
    let axis = arg_str(args, "axis")?;
    if !schema.axes.iter().any(|declared| declared == axis) {
        return Err(AppError::invalid(
            "args",
            format!(
                "`{axis}` is not an input axis this project declares: it declares {}",
                list(schema.axes.iter().map(String::as_str))
            ),
        ));
    }
    let value = arg_int(args, "value").ok_or_else(|| {
        AppError::invalid("args", "`value` is required and must be a whole number")
    })?;
    if !(-1000..=1000).contains(&value) {
        return Err(AppError::invalid(
            "args",
            "`value` is thousandths of a unit: it runs from -1000 to 1000",
        ));
    }
    Ok(EngineCommand::SetInput {
        axis: axis.to_owned(),
        value,
    })
}

/// A `say`: a line the project declares.
fn say_command(
    args: &BTreeMap<String, Value>,
    schema: &EngineSchema,
) -> Result<EngineCommand, AppError> {
    let line = arg_str(args, "line")?;
    if !schema.lines.iter().any(|declared| declared == line) {
        return Err(AppError::invalid(
            "args",
            format!(
                "`{line}` is not a dialogue line this project declares: it declares {}",
                list(schema.lines.iter().map(String::as_str))
            ),
        ));
    }
    Ok(EngineCommand::Say {
        line: line.to_owned(),
    })
}

impl Adapter for EngineAdapter {
    fn hello(&self) -> AppHello {
        let info = self.bridge.info();
        AppHello {
            name: String::from("engine"),
            version: String::from(env!("CARGO_PKG_VERSION")),
            kind: String::from("engine"),
            capabilities: self.capabilities(),
            step_mode: info.step_mode,
            profile: None,
        }
    }

    fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
        let info = self.bridge.info();
        Ok(vec![AppTarget {
            target: info.target,
            kind: String::from("engine"),
            step_mode: info.step_mode,
            capabilities: self.capabilities(),
        }])
    }

    fn describe(&self, target: &str) -> Result<AppDescribed, AppError> {
        let schema = self.bridge.schema();
        Ok(AppDescribed {
            target: target.to_owned(),
            hello: self.hello(),
            actions: schema.allowed(),
            observations: DECLARED_OBSERVATIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            // `app.control` is the class every adapter is gated on today;
            // `engine.control` is the class this surface needs and the one no
            // policy can grant yet.
            permissions: vec![String::from(CONTROL_ACTION), String::from(ENGINE_ACTION)],
        })
    }

    fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
        let target = params.target.as_str();
        let world = match self.bridge.world() {
            Ok(world) => world,
            Err(BridgeError::NoScene { reason }) => return Ok(AppTree::absent(target, reason)),
            Err(error) => return Err(AppError::failed(target, error.to_string())),
        };
        let depth = params.depth.unwrap_or(MAX_DEPTH);
        let rendered = render(
            &world,
            params.path.as_deref(),
            params.filter.as_deref(),
            depth,
        )
        .map_err(|reason| AppError::invalid("path", reason))?;
        Ok(AppTree {
            target: target.to_owned(),
            level: Coupling::Tree,
            nodes: rendered.nodes,
            truncated: rendered.truncated,
            absent: None,
            fallback: None,
        })
    }

    fn act(&self, params: &AppAct) -> Result<AppActed, AppError> {
        let target = params.target.as_str();
        let schema = self.bridge.schema();
        // The adapter's own allowlist check, and not only the registry's: a
        // caller that reaches an adapter directly must meet the same refusal, and
        // a project's schema is what narrows the closed set.
        if !schema.allowed().contains(&params.action) {
            return Err(AppError::UndeclaredAction {
                target: target.to_owned(),
                action: params.action.clone(),
                declared: schema.allowed(),
            });
        }
        let command = parse_command(params, &schema)?;
        self.bridge.command(&command).map_err(|error| match error {
            BridgeError::Refused { command, reason } => {
                AppError::failed(target, format!("the engine refused `{command}`: {reason}"))
            }
            other => AppError::failed(target, other.to_string()),
        })?;
        let world = self.world(target)?;
        let post = postcondition(&command, &world);
        Ok(AppActed {
            target: target.to_owned(),
            action: params.action.clone(),
            // `ok` is the postcondition and nothing else. A handler that set it
            // from its own optimism is the defect the mutation in
            // `crates/automata-app/tests` exists to catch.
            ok: post.satisfied,
            // An engine command is the structured route; there is no coordinate
            // route on this surface, so every action lands as an element.
            via: ActVia::Element,
            post,
        })
    }

    fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError> {
        let target = params.target.as_str();
        match params.what {
            Observation::UiTree => {
                let mut root = self
                    .bridge
                    .ui()
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                // Before the value exists, not after: a password field's name
                // that reached a frame has already reached a log and a turn.
                redact_tree(&mut root);
                let value = serde_json::to_value(&root)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Tree,
                    artifact: None,
                    value: Some(value),
                })
            }
            Observation::Screenshot => {
                let bytes = self
                    .bridge
                    .screenshot()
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
            Observation::Trace => {
                let rows = self
                    .bridge
                    .trace(TRACE_TICKS)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                let bytes = serde_json::to_vec(&rows)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                let artifact = self.store.write(
                    "trace",
                    &format!("{target}.trace.json"),
                    "application/json",
                    &bytes,
                )?;
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Tree,
                    artifact: Some(artifact),
                    value: None,
                })
            }
            Observation::Console | Observation::Network | Observation::Dom => {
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
        let info = self.bridge.info();
        if !info.step_mode.steppable() {
            return Err(AppError::NotSteppable {
                target: params.target.clone(),
                step_mode: info.step_mode,
            });
        }
        self.bridge
            .advance(params.ticks)
            .map_err(|error| AppError::failed(&params.target, error.to_string()))?;
        let world = self.world(&params.target)?;
        let digest =
            digest(&world).map_err(|error| AppError::failed(&params.target, error.to_string()))?;
        Ok(AppStepped {
            target: params.target.clone(),
            tick: world.tick,
            digest,
        })
    }

    fn snapshot(&self, params: &AppSnapshot) -> Result<AppSnapshotTaken, AppError> {
        let target = params.target.as_str();
        let info = self.bridge.info();
        if !info.step_mode.steppable() {
            // A realtime-only engine cannot promise that the same inputs reach the
            // same state, so it does not write a replayable artifact. Refusing is
            // how the flow is marked non-reproducible.
            return Err(AppError::Unsupported {
                target: target.to_owned(),
                verb: String::from("snapshot"),
                capabilities: self.capabilities(),
            });
        }
        let mut world = self.world(target)?;
        // Before the bytes exist, not after: a credential that reached the
        // artifact file has already reached a log, an event and a model turn.
        redact(&mut world);
        let bytes = serde_json::to_vec(&world)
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
        if !self.bridge.info().step_mode.steppable() {
            return Err(AppError::Unsupported {
                target: target.to_owned(),
                verb: String::from("wait_for"),
                capabilities: self.capabilities(),
            });
        }
        let world = self.world(target)?;
        let satisfied = match params.predicate.on {
            // The comparison runs against the rendered scene, which redacts a
            // field's value by name before anything is compared: a predicate that
            // matched a credential would be an oracle, and a wait on a secret is a
            // wait that never holds.
            PredicateOn::Tree => {
                let rendered = render(&world, None, None, MAX_DEPTH)
                    .map_err(|reason| AppError::invalid("predicate", reason))?;
                let text = serde_json::to_string(&rendered.nodes)
                    .map_err(|error| AppError::failed(target, error.to_string()))?;
                text.contains(&params.predicate.expect)
            }
            PredicateOn::Digest => {
                digest(&world).map_err(|error| AppError::failed(target, error.to_string()))?
                    == params.predicate.expect
            }
            PredicateOn::Dom => {
                return Err(AppError::Unsupported {
                    target: target.to_owned(),
                    verb: String::from("wait_for on a dom"),
                    capabilities: self.capabilities(),
                });
            }
            PredicateOn::Value => {
                return Err(AppError::Unsupported {
                    target: target.to_owned(),
                    verb: String::from("wait_for on a value"),
                    capabilities: self.capabilities(),
                });
            }
        };
        // A paused engine cannot change while a caller waits, so the wait is one
        // evaluation and `waited_ms` is zero. A caller that wants the world to
        // advance asks `step`; a poll loop here would be a `sleep` with a
        // predicate on it.
        Ok(AppWaited {
            target: target.to_owned(),
            satisfied,
            waited_ms: 0,
            level: Coupling::Tree,
        })
    }
}

/// The postcondition one command claims, evaluated against the world after it.
///
/// Every command in the closed set has one, and the mapping is here rather than
/// in the caller because only the adapter knows what its command was supposed to
/// have changed. A postcondition that cannot be evaluated is `false`, never an
/// assumption: a command the engine accepted and did not apply is exactly the
/// case this exists to report.
///
/// `check` uses the protocol's words. `node` is an entity that must be in the
/// scene (the spawn's own id), and `value` is a component field, an input axis or
/// the dialogue line the world holds now.
fn postcondition(command: &EngineCommand, world: &World) -> AppPostcondition {
    match command {
        EngineCommand::Spawn { name, .. } => {
            let present = world.entities.iter().any(|held| held.id == *name);
            AppPostcondition {
                check: String::from("node"),
                expect: name.clone(),
                observed: if present { name.clone() } else { String::new() },
                satisfied: present,
                waited_ms: 0,
            }
        }
        EngineCommand::SetComponent {
            entity,
            component,
            field: name,
            value,
        } => {
            let expect = value.render();
            let observed =
                field(world, entity, component, name).map_or_else(String::new, FieldValue::render);
            AppPostcondition {
                check: String::from("value"),
                satisfied: observed == expect,
                expect,
                observed,
                waited_ms: 0,
            }
        }
        EngineCommand::SetInput { axis, value } => {
            let expect = value.to_string();
            let observed = world
                .inputs
                .get(axis)
                .map_or_else(String::new, i64::to_string);
            AppPostcondition {
                check: String::from("value"),
                satisfied: observed == expect,
                expect,
                observed,
                waited_ms: 0,
            }
        }
        EngineCommand::Say { line } => {
            let observed = world
                .dialogue
                .as_ref()
                .map_or_else(String::new, |shown| shown.line.clone());
            AppPostcondition {
                check: String::from("value"),
                satisfied: observed == *line,
                expect: line.clone(),
                observed,
                waited_ms: 0,
            }
        }
    }
}

/// One string argument.
fn arg_str<'a>(args: &'a BTreeMap<String, Value>, name: &str) -> Result<&'a str, AppError> {
    args.get(name).and_then(Value::as_str).ok_or_else(|| {
        AppError::invalid("args", format!("`{name}` is required and must be a string"))
    })
}

/// One whole-number argument, or nothing when it is absent.
fn arg_int(args: &BTreeMap<String, Value>, name: &str) -> Option<i64> {
    args.get(name).and_then(Value::as_i64)
}

/// One whole-number argument that defaults to zero when it is absent, and is a
/// refusal when it is there and is not a number.
///
/// A silently zeroed coordinate would be the adapter answering a question the
/// caller did not ask: `x: "six"` is a malformed command, not an origin.
fn optional_int(args: &BTreeMap<String, Value>, name: &str) -> Result<i64, AppError> {
    args.get(name).map_or(Ok(0), |value| {
        value
            .as_i64()
            .ok_or_else(|| AppError::invalid("args", format!("`{name}` must be a whole number")))
    })
}

/// A JSON value as a field value, or nothing when it is not one of the three
/// types a component field holds.
fn field_value(value: &Value) -> Option<FieldValue> {
    match value {
        Value::Bool(held) => Some(FieldValue::Bool(*held)),
        Value::String(held) => Some(FieldValue::Text(held.clone())),
        Value::Number(held) => held.as_i64().map(FieldValue::Int),
        _ => None,
    }
}

/// A list of names as one sentence.
fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let collected: Vec<&str> = names.collect();
    if collected.is_empty() {
        return String::from("nothing");
    }
    collected.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_and_info_spell_the_members_a_bridge_sends() {
        // The plugin under `examples/engine-adapter` answers these two documents,
        // so the member names are the bridge's wire shape and the Rust type is the
        // one owner of them. A field renamed here reddens before the plugin can
        // drift into a second spelling.
        let info = EngineInfo {
            target: String::from("yard"),
            engine: String::from("godot"),
            version: String::from("4.5"),
            step_mode: StepMode::Pause,
            timestep_ms: 16,
        };
        let encoded = serde_json::to_value(&info);
        let Ok(encoded) = encoded else {
            panic!("an engine info is serialisable: {encoded:?}");
        };
        let members: Vec<&str> = encoded.as_object().map_or_else(Vec::new, |object| {
            object.keys().map(String::as_str).collect()
        });
        assert_eq!(
            members,
            ["engine", "step_mode", "target", "timestep_ms", "version"]
        );
        assert_eq!(encoded["step_mode"], "pause");

        let mut schema = EngineSchema {
            actions: vec![String::from("say")],
            ..EngineSchema::default()
        };
        schema.components.insert(
            String::from("Health"),
            BTreeMap::from([(String::from("hp"), FieldType::Int)]),
        );
        let encoded = serde_json::to_value(&schema);
        let Ok(encoded) = encoded else {
            panic!("a schema is serialisable: {encoded:?}");
        };
        assert_eq!(encoded["components"]["Health"]["hp"], "int");
        let decoded: Result<EngineSchema, _> = serde_json::from_value(encoded);
        assert!(decoded.is_ok(), "unexpected: {decoded:?}");
    }

    #[test]
    fn a_command_renders_its_subject_and_never_its_value() {
        let commands = [
            EngineCommand::Spawn {
                tag: String::from("prop"),
                name: String::from("crate-2"),
                x: 1,
                y: 2,
            },
            EngineCommand::SetComponent {
                entity: String::from("login"),
                component: String::from("Account"),
                field: String::from("user"),
                value: FieldValue::Text(String::from("ada")),
            },
            EngineCommand::SetInput {
                axis: String::from("move_x"),
                value: 1000,
            },
            EngineCommand::Say {
                line: String::from("hello"),
            },
        ];
        for command in commands {
            let rendered = command.render();
            assert_ne!(rendered, "");
            assert!(!rendered.contains("ada"), "{rendered}");
            assert!(!rendered.contains("1000"), "{rendered}");
        }
    }
}
