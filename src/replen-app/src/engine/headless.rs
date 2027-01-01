//! The headless engine: a deterministic fixed-timestep world the gate runs.
//!
//! The reference adapter ships against one engine as an example plugin - the
//! `GDScript` under `examples/engine-adapter/` - and this is the headless fixture
//! the tests use, so the contract is proven with no GPU, no editor and no
//! window. It is the same seam the desktop adapter's recorded bus is: the
//! adapter above it is the production code, and only the bridge is a stand-in.
//!
//! # Why the state is integers
//!
//! A replay is a claim, and a claim about floating point is a claim about the
//! platform. This world's positions are whole units and its axes are thousandths
//! of a unit, so every step is integer arithmetic and two runs of the same
//! recording produce the same digests on any machine. An engine with float state
//! owes its caller a tolerance instead, and `docs/app-adapter.md` states the one
//! this build can make.
//!
//! # The generator is part of the state
//!
//! [`HeadlessEngine::advance`] draws from a seeded generator for the non-player
//! entities' wander, and the generator's state is a field of [`World`]. A
//! snapshot that carried the seed but not the generator's position would resume a
//! different world, which is the defect this design exists to make impossible.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::replen_proto::app::{AppNode, StepMode};

use crate::replen_app::engine::scene::{
    Component, Dialogue, Entity, FieldType, FieldValue, TraceRow, World,
};
use crate::replen_app::engine::{
    Bridge, BridgeError, DECLARED_ACTIONS, EngineCommand, EngineInfo, EngineSchema,
};

/// The reference engine's fixed timestep, in milliseconds.
pub const TIMESTEP_MS: u32 = 16;

/// The reference world's seed.
pub const SEED: u64 = 0x5eed_1234_5678_9abc;

/// How far one tick moves the player at a fully deflected axis.
pub const SPEED_PER_TICK: i64 = 8;

/// How far from the origin the reference world lets an entity move.
pub const BOUND: i64 = 64;

/// How many ticks the reference engine keeps a trace of.
pub const MAX_HISTORY: usize = 128;

/// The reference engine, as a [`Bridge`] over one in-memory world.
///
/// It is a fixture and it is honest: it applies the command it was given, or it
/// refuses it, and it never reports a change it did not make. That is what lets a
/// postcondition mean something - a fixture that acknowledged anything would make
/// every check a check of the fixture.
pub struct HeadlessEngine {
    state: Mutex<State>,
}

/// Everything one engine holds behind its lock.
struct State {
    world: World,
    history: Vec<TraceRow>,
    pending: Vec<String>,
}

impl HeadlessEngine {
    /// The reference world: a yard with a player, a guard, a crate and a login.
    ///
    /// The login entity holds a credential so the redaction has something to
    /// protect, exactly as the desktop's recorded window holds a password field.
    #[must_use]
    pub fn new() -> Self {
        Self::from_world(reference_world())
    }

    /// An engine resuming `world`, with no trace of the ticks before it.
    ///
    /// A resumed engine's history starts empty because it did not see those
    /// ticks: a trace that claimed them would be a record of something the engine
    /// was not present for.
    #[must_use]
    pub const fn from_world(world: World) -> Self {
        Self {
            state: Mutex::new(State {
                world,
                history: Vec::new(),
                pending: Vec::new(),
            }),
        }
    }

    /// The lock, with a poisoned one reported as a refusal.
    ///
    /// A panic while the world was held is a fact the caller must not read past,
    /// so it is a [`BridgeError::Failed`] rather than a recovered guard: the
    /// cassette recovers because it is a recording, and this is a simulation a
    /// test asserts on.
    fn state(&self) -> Result<MutexGuard<'_, State>, BridgeError> {
        self.state.lock().map_err(|_| BridgeError::Failed {
            doing: String::from("locking the world"),
            reason: String::from(
                "a panic held this engine's world and its state cannot be trusted",
            ),
        })
    }
}

impl Default for HeadlessEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Bridge for HeadlessEngine {
    fn info(&self) -> EngineInfo {
        EngineInfo {
            target: String::from("yard"),
            engine: String::from("godot"),
            version: String::from("4.5"),
            step_mode: StepMode::Pause,
            timestep_ms: TIMESTEP_MS,
        }
    }

    fn schema(&self) -> EngineSchema {
        let mut components = BTreeMap::new();
        components.insert(
            String::from("Account"),
            fields(&[
                ("password", FieldType::Text),
                ("pin", FieldType::Text),
                ("user", FieldType::Text),
            ]),
        );
        components.insert(
            String::from("Health"),
            fields(&[("alive", FieldType::Bool), ("hp", FieldType::Int)]),
        );
        components.insert(
            String::from("Session"),
            fields(&[("token", FieldType::Text)]),
        );
        components.insert(
            String::from("Transform"),
            fields(&[("x", FieldType::Int), ("y", FieldType::Int)]),
        );
        EngineSchema {
            actions: DECLARED_ACTIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            components,
            axes: vec![String::from("move_x"), String::from("move_y")],
            lines: vec![String::from("bye"), String::from("hello")],
        }
    }

    fn world(&self) -> Result<World, BridgeError> {
        Ok(self.state()?.world.clone())
    }

    fn ui(&self) -> Result<AppNode, BridgeError> {
        let tick = self.state()?.world.tick;
        let mut root = AppNode::leaf("ui", "control", "HUD");
        root.children
            .push(AppNode::leaf("ui/ticks", "label", format!("Ticks: {tick}")));
        // A login menu the engine draws itself. Its name is the credential, which
        // is what makes the adapter's role-based redaction a claim rather than a
        // formality.
        root.children
            .push(AppNode::leaf("ui/login", "password text", "hunter2"));
        Ok(root)
    }

    fn command(&self, command: &EngineCommand) -> Result<(), BridgeError> {
        let mut state = self.state()?;
        let rendered = command.render();
        match command {
            EngineCommand::Spawn { tag, name, x, y } => {
                if state.world.entities.iter().any(|held| held.id == *name) {
                    return Err(BridgeError::Refused {
                        command: rendered,
                        reason: format!("an entity `{name}` is already in the scene"),
                    });
                }
                state.world.entities.push(Entity {
                    id: name.clone(),
                    tag: tag.clone(),
                    name: name.clone(),
                    active: true,
                    components: vec![Component {
                        name: String::from("Transform"),
                        fields: BTreeMap::from([
                            (String::from("x"), FieldValue::Int(*x)),
                            (String::from("y"), FieldValue::Int(*y)),
                        ]),
                    }],
                });
            }
            EngineCommand::SetComponent {
                entity,
                component,
                field,
                value,
            } => {
                let held = state
                    .world
                    .entities
                    .iter_mut()
                    .find(|candidate| candidate.id == *entity)
                    .ok_or_else(|| BridgeError::Refused {
                        command: rendered.clone(),
                        reason: format!("`{entity}` is not an entity in the scene"),
                    })?;
                let held = held
                    .components
                    .iter_mut()
                    .find(|candidate| candidate.name == *component)
                    .ok_or_else(|| BridgeError::Refused {
                        command: rendered.clone(),
                        reason: format!("`{entity}` carries no `{component}` component"),
                    })?;
                let name = held.name.clone();
                let slot = held
                    .fields
                    .get_mut(field)
                    .ok_or_else(|| BridgeError::Refused {
                        command: rendered.clone(),
                        reason: format!("`{name}` has no `{field}` field"),
                    })?;
                if slot.field_type() != value.field_type() {
                    return Err(BridgeError::Refused {
                        command: rendered,
                        reason: format!(
                            "`{name}.{field}` holds `{}`, and `{}` is not one",
                            slot.type_word(),
                            value.type_word()
                        ),
                    });
                }
                *slot = value.clone();
            }
            EngineCommand::SetInput { axis, value } => {
                let slot =
                    state
                        .world
                        .inputs
                        .get_mut(axis)
                        .ok_or_else(|| BridgeError::Refused {
                            command: rendered.clone(),
                            reason: format!("`{axis}` is not an input axis"),
                        })?;
                *slot = *value;
            }
            EngineCommand::Say { line } => {
                state.world.dialogue = Some(Dialogue {
                    speaker: String::from("Guard"),
                    line: line.clone(),
                });
            }
        }
        state.pending.push(rendered);
        drop(state);
        Ok(())
    }

    fn advance(&self, ticks: u32) -> Result<(), BridgeError> {
        let mut state = self.state()?;
        for _ in 0..ticks {
            step_once(&mut state.world);
            // A row carries the tick and the commands, and no digest: the digest a
            // caller compares is `app.step`'s, computed by the adapter over the
            // world it reads. `TraceRow`'s doc states why a second, bridge-side
            // number would be worse than none.
            let row = TraceRow {
                tick: state.world.tick,
                actions: std::mem::take(&mut state.pending),
            };
            state.history.push(row);
            if state.history.len() > MAX_HISTORY {
                state.history.remove(0);
            }
        }
        drop(state);
        Ok(())
    }

    fn trace(&self, ticks: usize) -> Result<Vec<TraceRow>, BridgeError> {
        let state = self.state()?;
        let start = state.history.len().saturating_sub(ticks);
        Ok(state.history[start..].to_vec())
    }

    fn screenshot(&self) -> Result<Vec<u8>, BridgeError> {
        let tick = self.state()?.world.tick;
        let mut bytes = vec![0x89, 0x50, 0x4e, 0x47];
        bytes.extend_from_slice(&tick.to_be_bytes());
        Ok(bytes)
    }
}

/// One fixed timestep: the player moves by its axes, and the guard wanders.
fn step_once(world: &mut World) {
    world.tick += 1;
    let player = world.player.clone();
    let horizontal = axis(world, "move_x") * SPEED_PER_TICK / 1000;
    let vertical = axis(world, "move_y") * SPEED_PER_TICK / 1000;
    if let Some(fields) = transform(world, &player) {
        move_field(fields, "x", horizontal);
        move_field(fields, "y", vertical);
    }
    // The generator advances once per tick whether or not anything reads it, so
    // its position is a function of the tick count alone.
    world.rng = world
        .rng
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let wander = i64::try_from((world.rng >> 33) % 3).unwrap_or(0) - 1;
    if let Some(fields) = transform(world, "npc-1") {
        move_field(fields, "x", wander);
    }
}

/// One axis in thousandths, or zero when the world holds none.
fn axis(world: &World, name: &str) -> i64 {
    world.inputs.get(name).copied().unwrap_or(0)
}

/// One entity's transform component's fields.
fn transform<'a>(world: &'a mut World, id: &str) -> Option<&'a mut BTreeMap<String, FieldValue>> {
    let entity = world.entities.iter_mut().find(|held| held.id == id)?;
    let component = entity
        .components
        .iter_mut()
        .find(|held| held.name == "Transform")?;
    Some(&mut component.fields)
}

/// Move one integer field by `delta`, inside the world's bound.
fn move_field(fields: &mut BTreeMap<String, FieldValue>, name: &str, delta: i64) {
    if let Some(FieldValue::Int(value)) = fields.get_mut(name) {
        *value = value.saturating_add(delta).clamp(-BOUND, BOUND);
    }
}

/// The reference world.
fn reference_world() -> World {
    World {
        level: String::from("yard"),
        tick: 0,
        timestep_ms: TIMESTEP_MS,
        seed: SEED,
        rng: SEED,
        player: String::from("player"),
        inputs: BTreeMap::from([(String::from("move_x"), 0), (String::from("move_y"), 0)]),
        entities: vec![
            Entity {
                id: String::from("crate-1"),
                tag: String::from("prop"),
                name: String::from("Crate"),
                active: true,
                components: vec![Component {
                    name: String::from("Transform"),
                    fields: BTreeMap::from([
                        (String::from("x"), FieldValue::Int(4)),
                        (String::from("y"), FieldValue::Int(-2)),
                    ]),
                }],
            },
            Entity {
                id: String::from("login"),
                tag: String::from("npc"),
                name: String::from("Login"),
                active: true,
                components: vec![Component {
                    name: String::from("Account"),
                    fields: BTreeMap::from([
                        (
                            String::from("password"),
                            FieldValue::Text(String::from("hunter2")),
                        ),
                        (
                            String::from("pin"),
                            FieldValue::Text(String::from("pin-4821")),
                        ),
                        (String::from("user"), FieldValue::Text(String::from("ada"))),
                    ]),
                }],
            },
            Entity {
                id: String::from("npc-1"),
                tag: String::from("npc"),
                name: String::from("Guard"),
                active: true,
                components: vec![
                    Component {
                        name: String::from("Health"),
                        fields: BTreeMap::from([
                            (String::from("alive"), FieldValue::Bool(true)),
                            (String::from("hp"), FieldValue::Int(6)),
                        ]),
                    },
                    // A credential whose component groups nothing: this is what
                    // proves the field half of the secret rule on its own, since
                    // `Account`'s fields would be redacted by the component.
                    Component {
                        name: String::from("Session"),
                        fields: BTreeMap::from([(
                            String::from("token"),
                            FieldValue::Text(String::from("tok-9931")),
                        )]),
                    },
                    Component {
                        name: String::from("Transform"),
                        fields: BTreeMap::from([
                            (String::from("x"), FieldValue::Int(12)),
                            (String::from("y"), FieldValue::Int(0)),
                        ]),
                    },
                ],
            },
            Entity {
                id: String::from("player"),
                tag: String::from("player"),
                name: String::from("Player"),
                active: true,
                components: vec![
                    Component {
                        name: String::from("Health"),
                        fields: BTreeMap::from([
                            (String::from("alive"), FieldValue::Bool(true)),
                            (String::from("hp"), FieldValue::Int(10)),
                        ]),
                    },
                    Component {
                        name: String::from("Transform"),
                        fields: BTreeMap::from([
                            (String::from("x"), FieldValue::Int(0)),
                            (String::from("y"), FieldValue::Int(0)),
                        ]),
                    },
                ],
            },
        ],
        dialogue: None,
    }
}

/// A field table from a list of pairs.
fn fields(pairs: &[(&str, FieldType)]) -> BTreeMap<String, FieldType> {
    pairs
        .iter()
        .map(|(name, kind)| ((*name).to_owned(), *kind))
        .collect()
}
