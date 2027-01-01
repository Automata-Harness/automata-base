//! The game-engine adapter's behaviour, driven through the protocol with no GPU.
//!
//! The offline gate has no editor, no display and no engine, so this file is what
//! makes the engine adapter's behaviour a claim rather than a design: the same
//! adapter, the same registry and the same gate the daemon uses, with the bridge
//! replaced by [`HeadlessEngine`] - a deterministic fixed-timestep world.
//!
//! Every guard this file asserts has a mutation that reddens it, and the mutation
//! is named in `docs/app-adapter.md`'s table so a reviewer can run it:
//!
//! | Behaviour | Test | Mutation |
//! |---|---|---|
//! | a credential never reaches a file | `a_password_value_cannot_reach_an_artifact_file` | drop the `redact` in `snapshot` |
//! | a component groups credentials | `a_component_whose_name_is_a_credential_redacts_every_field` | drop `is_secret_component` from `is_secret_field` |
//! | a field name is a credential anywhere | `a_field_name_is_a_credential_wherever_it_sits` | drop `is_secret_name` from `is_secret_field` |
//! | a filter cannot probe a credential | `a_filter_cannot_probe_a_password_value` | compare the raw value in the walk |
//! | a wait cannot probe a credential | `a_wait_cannot_probe_a_password_value` | the same walk, unredacted |
//! | a UI tree redacts a password field | `a_ui_tree_redacts_a_password_field` | drop `redact_tree` |
//! | `ok` is the postcondition | `an_action_that_was_delivered_but_not_confirmed_is_ok_false` | set `ok` from the adapter |
//! | a project's allowlist is enforced | `an_action_the_project_does_not_allow_is_refused_twice` | drop the adapter's own check (`apps.rs`'s unit test proves the registry half) |
//! | no arbitrary reflection | `a_component_field_the_project_does_not_declare_is_refused` | pass the args through |
//! | a realtime engine claims no replay | `a_realtime_engine_says_so_and_refuses_step_and_snapshot` | answer `step`, `snapshot` or `wait_for` regardless |
//! | an unloaded level is absent, not empty | `a_level_that_is_not_loaded_answers_absent` | answer an empty tree |
//! | the trace row is the plugin's shape | `the_trace_row_is_the_shape_the_plugin_emits` | add a member to `TraceRow` or to the plugin's literal |

use replen_base::replen_core::WORKSPACE_MARKER;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use replen_base::replen_app::CONTROL_ACTION;
use replen_base::replen_app::adapter::{Adapter, AppError};
use replen_base::replen_app::apps::{Apps, Denial, Gate};
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::engine::headless::HeadlessEngine;
use replen_base::replen_app::engine::scene::{FieldValue, TraceRow, World, digest};
use replen_base::replen_app::engine::{
    Bridge, BridgeError, DECLARED_ACTIONS, DECLARED_OBSERVATIONS, ENGINE_ACTION, EngineAdapter,
    EngineCommand, EngineInfo, EngineSchema,
};
use replen_base::replen_proto::Value;
use replen_base::replen_proto::app::{
    ActVia, AppAct, AppInspect, AppObserve, AppSnapshot, AppStep, AppWaitFor, Coupling,
    Observation, Predicate, PredicateOn, REDACTED, StepMode,
};

// ------------------------------------------------------------------- helpers

/// A gate that allows every target: the gate's own refusal is `one_protocol.rs`'s
/// and the daemon's, and this file is about the adapter.
struct Open;

impl Gate for Open {
    fn control(&self, _target: &str) -> Result<(), Denial> {
        Ok(())
    }
}

/// The reference adapter, the engine under it, and the store its bytes land in.
fn reference(
    label: &str,
) -> Result<
    (
        replen_base::replen_testkit::TempDir,
        Arc<HeadlessEngine>,
        EngineAdapter,
    ),
    Box<dyn std::error::Error>,
> {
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
    let engine = Arc::new(HeadlessEngine::new());
    let adapter = EngineAdapter::new(Arc::clone(&engine) as Arc<dyn Bridge>, store);
    Ok((workspace, engine, adapter))
}

/// One registry over an adapter, for the deadline and gate paths.
fn registry(
    label: &str,
    bridge: Arc<dyn Bridge>,
) -> Result<(replen_base::replen_testkit::TempDir, Apps), Box<dyn std::error::Error>> {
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
    let mut apps = Apps::new();
    apps.register(Arc::new(EngineAdapter::new(bridge, store)));
    Ok((workspace, apps))
}

/// One act, with the arguments named the way the protocol names them.
fn act(action: &str, args: &[(&str, Value)]) -> AppAct {
    AppAct {
        target: String::from("yard"),
        action: action.to_owned(),
        args: args
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    }
}

/// A string argument.
fn text(value: &str) -> Value {
    Value::String(value.to_owned())
}

/// One node by its path, from a tree's roots.
fn node<'a>(
    roots: &'a [replen_base::replen_proto::app::AppNode],
    path: &str,
) -> Option<&'a replen_base::replen_proto::app::AppNode> {
    for root in roots {
        if root.node == path {
            return Some(root);
        }
        if let Some(found) = node(&root.children, path) {
            return Some(found);
        }
    }
    None
}

/// The reference bridge, with one behaviour changed.
///
/// One struct rather than four wrappers: every variant differs in one method, and
/// four near-identical `Bridge` impls would be four places for a test to drift.
struct Variant {
    inner: HeadlessEngine,
    mode: StepMode,
    allow: Option<Vec<String>>,
    lazy: bool,
    no_level: bool,
}

impl Variant {
    fn new() -> Self {
        Self {
            inner: HeadlessEngine::new(),
            mode: StepMode::Pause,
            allow: None,
            lazy: false,
            no_level: false,
        }
    }
}

impl Bridge for Variant {
    fn info(&self) -> EngineInfo {
        let mut info = self.inner.info();
        info.step_mode = self.mode;
        info
    }

    fn schema(&self) -> EngineSchema {
        let mut schema = self.inner.schema();
        if let Some(allow) = &self.allow {
            schema.actions.retain(|name| allow.contains(name));
        }
        schema
    }

    fn world(&self) -> Result<World, BridgeError> {
        if self.no_level {
            return Err(BridgeError::NoScene {
                reason: String::from("no level is loaded"),
            });
        }
        self.inner.world()
    }

    fn ui(&self) -> Result<replen_base::replen_proto::app::AppNode, BridgeError> {
        if self.no_level {
            return Err(BridgeError::NoScene {
                reason: String::from("no level is loaded"),
            });
        }
        self.inner.ui()
    }

    fn command(&self, command: &EngineCommand) -> Result<(), BridgeError> {
        if self.lazy {
            // The defect the postcondition exists to catch: the engine took the
            // command and did nothing.
            return Ok(());
        }
        self.inner.command(command)
    }

    fn advance(&self, ticks: u32) -> Result<(), BridgeError> {
        self.inner.advance(ticks)
    }

    fn trace(&self, ticks: usize) -> Result<Vec<TraceRow>, BridgeError> {
        self.inner.trace(ticks)
    }

    fn screenshot(&self) -> Result<Vec<u8>, BridgeError> {
        self.inner.screenshot()
    }
}

// -------------------------------------------------------------- the whole flow

// -------------------------------------------------------------- the whole flow

#[test]
fn connect_and_inspect_the_scene() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, _engine, adapter) = reference("app-engine-flow")?;

    // Connect: the adapter says what it is, and how the world advances.
    let hello = adapter.hello();
    assert_eq!(hello.kind, "engine");
    assert_eq!(hello.name, "engine");
    assert_eq!(hello.step_mode, StepMode::Pause);
    assert_eq!(
        hello.capabilities,
        ["act", "inspect", "observe", "snapshot", "step"],
        "a steppable engine declares the verbs it can honour"
    );
    let targets = adapter.targets().map_err(|error| error.to_string())?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].target, "yard");
    assert_eq!(targets[0].step_mode, StepMode::Pause);
    let described = adapter
        .describe("yard")
        .map_err(|error| error.to_string())?;
    assert_eq!(described.actions, DECLARED_ACTIONS);
    assert_eq!(described.observations, DECLARED_OBSERVATIONS);
    assert!(
        described
            .permissions
            .contains(&String::from(CONTROL_ACTION)),
        "every target is gated on `app.control` today"
    );
    assert!(
        described.permissions.contains(&String::from(ENGINE_ACTION)),
        "and declares the class the engine surface needs"
    );

    // Inspect: the scene, as a tree of the level, its entities, their components
    // and their fields.
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(tree.level, Coupling::Tree);
    assert!(tree.has_tree());
    assert!(!tree.truncated);
    let root = tree.nodes.first().ok_or("the level is the root")?;
    assert_eq!(root.role, "level");
    assert_eq!(root.name, "yard");
    let player = node(&tree.nodes, "/player").ok_or("the scene holds a player")?;
    assert_eq!(player.role, "player");
    assert_eq!(player.name, "Player");
    let health = node(&tree.nodes, "/player/Health").ok_or("the player has health")?;
    assert_eq!(health.role, "component");
    let hit_points = node(&tree.nodes, "/player/Health/hp").ok_or("health has hit points")?;
    assert_eq!(hit_points.role, "int");
    assert_eq!(hit_points.name, "hp = 10");

    // A path names where the read starts, and a depth cuts it.
    let component = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            path: Some(String::from("/player/Health")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(component.nodes.len(), 1);
    assert_eq!(component.nodes[0].node, "/player/Health");
    let shallow = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            depth: Some(0),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(shallow.nodes.len(), 1, "depth 0 reads the level alone");
    assert!(shallow.truncated, "and says the walk was cut");
    Ok(())
}

#[test]
fn act_answers_a_typed_postcondition_for_every_command() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, _engine, adapter) = reference("app-engine-commands")?;

    // Act: a typed command, with a postcondition the world answered.
    let spawned = adapter
        .act(&act(
            "spawn",
            &[("tag", text("prop")), ("name", text("crate-2"))],
        ))
        .map_err(|error| error.to_string())?;
    assert_eq!(spawned.via, ActVia::Element);
    assert_eq!(spawned.post.check, "node");
    assert_eq!(spawned.post.expect, "crate-2");
    assert_eq!(spawned.post.observed, "crate-2");
    assert!(spawned.ok, "{:?}", spawned.post);

    let set = adapter
        .act(&act(
            "set_component",
            &[
                ("entity", text("player")),
                ("component", text("Health")),
                ("field", text("hp")),
                ("value", Value::from(7)),
            ],
        ))
        .map_err(|error| error.to_string())?;
    assert_eq!(set.post.check, "value");
    assert_eq!(set.post.expect, "7");
    assert_eq!(set.post.observed, "7");
    assert!(set.ok);

    let axis = adapter
        .act(&act(
            "set_input",
            &[("axis", text("move_x")), ("value", Value::from(1000))],
        ))
        .map_err(|error| error.to_string())?;
    assert_eq!(axis.post.observed, "1000");
    assert!(axis.ok);

    let said = adapter
        .act(&act("say", &[("line", text("hello"))]))
        .map_err(|error| error.to_string())?;
    assert_eq!(said.post.check, "value");
    assert_eq!(said.post.observed, "hello");
    assert!(said.ok);
    Ok(())
}

#[test]
fn step_and_observe_the_world() -> Result<(), Box<dyn std::error::Error>> {
    let (workspace, _engine, adapter) = reference("app-engine-observe")?;
    // One command first, so the trace has something to record.
    adapter
        .act(&act(
            "spawn",
            &[("tag", text("prop")), ("name", text("crate-2"))],
        ))
        .map_err(|error| error.to_string())?;

    // Step: the tick the world reached, and the digest of its state.
    let stepped = adapter
        .step(&AppStep {
            target: String::from("yard"),
            ticks: 3,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(stepped.tick, 3);
    assert_eq!(stepped.digest.len(), 64, "a blake3 digest in hex");
    let again = adapter
        .step(&AppStep {
            target: String::from("yard"),
            ticks: 1,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(again.tick, 4);
    assert_ne!(
        stepped.digest, again.digest,
        "a tick changed the world, so the digest moved"
    );

    // Observe: the engine's own UI tree, a screenshot artifact, and a trace.
    let ui = adapter
        .observe(&AppObserve {
            target: String::from("yard"),
            what: Observation::UiTree,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(ui.level, Coupling::Tree);
    assert!(ui.artifact.is_none());
    let value = ui.value.ok_or("a UI tree is a value")?;
    assert_eq!(value["role"], "control");

    let shot = adapter
        .observe(&AppObserve {
            target: String::from("yard"),
            what: Observation::Screenshot,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(shot.level, Coupling::Pixels);
    let artifact = shot.artifact.ok_or("a screenshot is an artifact")?;
    assert_eq!(artifact.kind, "screenshot");
    assert_eq!(artifact.media, "image/png");
    assert!(!artifact.path.starts_with('/'), "{}", artifact.path);
    let bytes = std::fs::read(workspace.path().join(&artifact.path))?;
    assert_eq!(bytes.len() as u64, artifact.bytes);

    let traced = adapter
        .observe(&AppObserve {
            target: String::from("yard"),
            what: Observation::Trace,
        })
        .map_err(|error| error.to_string())?;
    let artifact = traced.artifact.ok_or("a trace is an artifact")?;
    assert_eq!(artifact.kind, "trace");
    let rows: Vec<TraceRow> =
        serde_json::from_slice(&std::fs::read(workspace.path().join(&artifact.path))?)?;
    assert_eq!(rows.len(), 4, "one row per tick since the engine started");
    assert_eq!(rows[3].tick, 4);
    assert_eq!(
        rows[0].actions,
        ["spawn prop crate-2"],
        "a trace row carries each command's name and subject, never its value"
    );

    // The DOM is a browser's, and an engine refuses it by name.
    let refused = adapter.observe(&AppObserve {
        target: String::from("yard"),
        what: Observation::Dom,
    });
    assert!(
        matches!(refused, Err(AppError::Unsupported { .. })),
        "unexpected: {refused:?}"
    );
    Ok(())
}

#[test]
fn a_snapshot_is_a_replayable_artifact_of_the_world() -> Result<(), Box<dyn std::error::Error>> {
    let (workspace, engine, adapter) = reference("app-engine-snapshot")?;
    adapter
        .step(&AppStep {
            target: String::from("yard"),
            ticks: 2,
        })
        .map_err(|error| error.to_string())?;
    let taken = adapter
        .snapshot(&AppSnapshot {
            target: String::from("yard"),
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(taken.artifact.kind, "snapshot");
    assert_eq!(taken.artifact.media, "application/json");
    let bytes = std::fs::read(workspace.path().join(&taken.artifact.path))?;
    let world: World = serde_json::from_slice(&bytes)?;
    let live = engine.world().map_err(|error| error.to_string())?;
    assert_eq!(world.tick, 2);
    assert_eq!(world.timestep_ms, live.timestep_ms);
    assert_eq!(world.seed, live.seed);
    assert_eq!(
        world.rng, live.rng,
        "the generator's position is part of the state, or a replay diverges"
    );
    Ok(())
}

// ------------------------------------------------------------------ redaction

#[test]
fn a_password_value_cannot_reach_an_artifact_file() -> Result<(), Box<dyn std::error::Error>> {
    // The security case, and it reads the bytes rather than the value it was
    // given. `snapshot` writes a file, so a redaction that lived only on the
    // inspect path would leave the credential in that file - and no test read the
    // artifact. This one does.
    let (workspace, _engine, adapter) = reference("app-engine-snapshot-secret")?;
    let taken = adapter
        .snapshot(&AppSnapshot {
            target: String::from("yard"),
        })
        .map_err(|error| error.to_string())?;
    let path = workspace.path().join(&taken.artifact.path);
    let text = String::from_utf8(std::fs::read(&path)?)?;
    assert!(
        !text.contains("hunter2"),
        "the credential reached the artifact file: {text}"
    );
    // `pin` is not secret by its own name: it is secret because it sits under
    // `Account`. Deleting the component half of `is_secret_field` leaves this
    // value in the file, which is what this assertion exists to catch.
    assert!(
        !text.contains("pin-4821"),
        "a field under a credential component reached the artifact file: {text}"
    );
    // `token` is a credential by its own name, under a component that groups
    // nothing. Deleting the field half of `is_secret_field` leaves it here.
    assert!(
        !text.contains("tok-9931"),
        "a field whose name is a credential reached the artifact file: {text}"
    );
    assert!(
        text.contains(REDACTED),
        "the field is still there, redacted: {text}"
    );
    assert!(text.contains("password"), "{text}");
    assert_eq!(
        taken.artifact.digest,
        blake3::hash(text.as_bytes()).to_hex().to_string(),
        "the digest describes the bytes that were written"
    );
    Ok(())
}

#[test]
fn a_redacted_snapshot_replays_to_the_same_digest() -> Result<(), Box<dyn std::error::Error>> {
    // The tolerance, as a test: the artifact's bytes are redacted, and they still
    // resume a world whose digest is the live one's, because the digest excludes
    // what the redaction replaced. That is the claim `docs/app-adapter.md` makes.
    let (workspace, engine, adapter) = reference("app-engine-resume")?;
    adapter
        .step(&AppStep {
            target: String::from("yard"),
            ticks: 2,
        })
        .map_err(|error| error.to_string())?;
    let live = engine.world().map_err(|error| error.to_string())?;
    let taken = adapter
        .snapshot(&AppSnapshot {
            target: String::from("yard"),
        })
        .map_err(|error| error.to_string())?;
    let redacted: World =
        serde_json::from_slice(&std::fs::read(workspace.path().join(&taken.artifact.path))?)?;
    assert_ne!(
        redacted, live,
        "the artifact really is the redacted world, not the raw one"
    );
    assert_eq!(
        digest(&redacted).map_err(|error| error.to_string())?,
        digest(&live).map_err(|error| error.to_string())?,
        "a redacted snapshot resumes the same digest"
    );
    Ok(())
}

#[test]
fn a_filter_cannot_probe_a_password_value() -> Result<(), Box<dyn std::error::Error>> {
    // The oracle one layer out. `filter` is caller input, and the scene holds a
    // credential. A filter compared against the raw value would answer "yes, that
    // password is in the scene", so the comparison runs against the derived name.
    let (_workspace, _engine, adapter) = reference("app-engine-filter-secret")?;
    let probed = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            filter: Some(String::from("hunter2")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        probed.nodes.len(),
        0,
        "a filter naming a credential found a node: {}",
        serde_json::to_string(&probed)?
    );

    // And the filter is not simply dead: a field it may read still matches, and a
    // tag still matches. `Account` is a credential component, so `user` is not
    // readable either - the filter's live half is a field outside it.
    let found = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            filter: Some(String::from("hp = 10")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        found.nodes.len(),
        1,
        "the player's health is readable: {}",
        serde_json::to_string(&found)?
    );
    assert_eq!(found.nodes[0].node, "/player/Health/hp");

    let tagged = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            filter: Some(String::from("npc")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(tagged.nodes.len(), 2, "two entities carry the `npc` tag");

    // The placeholder is the only word a filter can match on a secret field, and
    // every field under `Account` answers to it: the component is a credential, so
    // its three fields are redacted and none of them is readable by its value.
    let placeholder = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            filter: Some(String::from(REDACTED)),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    let paths: Vec<&str> = placeholder
        .nodes
        .iter()
        .map(|node| node.node.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "/login/Account/password",
            "/login/Account/pin",
            "/login/Account/user",
            "/npc-1/Session/token",
        ],
        "every credential field answers to the placeholder, and nothing else does"
    );
    assert!(
        placeholder.nodes.iter().all(|node| node.redacted),
        "a placeholder match is a redacted node"
    );
    Ok(())
}

#[test]
fn a_component_whose_name_is_a_credential_redacts_every_field()
-> Result<(), Box<dyn std::error::Error>> {
    // The component half of the secret rule, and the reason a field-name-only rule
    // is not enough: `pin` is not secret by its own name, and it sits under
    // `Account`. Both the inspect path and the snapshot's bytes are checked, and
    // the inspect check reads the tree the adapter would hand a caller rather than
    // the decision behind it.
    let (_workspace, _engine, adapter) = reference("app-engine-component-secret")?;
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            path: Some(String::from("/login/Account")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    let pin = node(&tree.nodes, "/login/Account/pin").ok_or("the account holds a pin")?;
    assert!(
        pin.redacted,
        "a field under `Account` is a credential: {pin:?}"
    );
    assert_eq!(pin.name, format!("pin = {REDACTED}"));
    assert_eq!(pin.role, "redacted");
    let encoded = serde_json::to_string(&tree)?;
    assert!(
        !encoded.contains("pin-4821"),
        "the pin reached the tree: {encoded}"
    );

    // The filter cannot probe it either, which is the same ordering as the
    // password case: the safe name is derived before the comparison.
    let probed = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            filter: Some(String::from("pin-4821")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        probed.nodes.len(),
        0,
        "a filter naming a pin found a node: {}",
        serde_json::to_string(&probed)?
    );
    Ok(())
}

#[test]
fn a_field_name_is_a_credential_wherever_it_sits() -> Result<(), Box<dyn std::error::Error>> {
    // The field half of the rule, on its own. `token` sits under `Session`, which
    // groups nothing, so nothing but the field's name can make it a credential.
    // Without this test the component rule would hide a dead `is_secret_name`:
    // `Account.password` is redacted by its component whatever the field branch
    // does. Deleting `is_secret_name` from `is_secret_field` reds this and the
    // artifact assertion for `tok-9931`.
    let (_workspace, _engine, adapter) = reference("app-engine-field-secret")?;
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            path: Some(String::from("/npc-1/Session")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    let token =
        node(&tree.nodes, "/npc-1/Session/token").ok_or("the guard holds a session token")?;
    assert!(token.redacted, "`token` is a credential by name: {token:?}");
    assert_eq!(token.name, format!("token = {REDACTED}"));
    assert_eq!(token.role, "redacted");
    let encoded = serde_json::to_string(&tree)?;
    assert!(
        !encoded.contains("tok-9931"),
        "the token reached the tree: {encoded}"
    );
    Ok(())
}

#[test]
fn a_wait_cannot_probe_a_password_value() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, apps) = registry(
        "app-engine-wait-secret",
        Arc::new(HeadlessEngine::new()) as Arc<dyn Bridge>,
    )?;
    let probed = apps
        .wait_for(
            &Open,
            &AppWaitFor {
                target: String::from("yard"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("hunter2"),
                },
                deadline_ms: 100,
            },
        )
        .map_err(|error| error.to_string())?;
    assert!(
        !probed.satisfied,
        "a wait on a credential answered `true`, which is an oracle"
    );
    let found = apps
        .wait_for(
            &Open,
            &AppWaitFor {
                target: String::from("yard"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("Guard"),
                },
                deadline_ms: 100,
            },
        )
        .map_err(|error| error.to_string())?;
    assert!(found.satisfied, "the guard is in the scene");
    Ok(())
}

#[test]
fn a_ui_tree_redacts_a_password_field() -> Result<(), Box<dyn std::error::Error>> {
    // The engine draws its own login menu, so the `Control` tree is a second path
    // a credential could leave by. It is redacted by role, before the value is
    // built, and the assertion is on the serialised value - what a frame would
    // carry.
    let (_workspace, _engine, adapter) = reference("app-engine-ui-secret")?;
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("yard"),
            what: Observation::UiTree,
        })
        .map_err(|error| error.to_string())?;
    let value = observed.value.ok_or("a UI tree is a value")?;
    let encoded = serde_json::to_string(&value)?;
    assert!(
        !encoded.contains("hunter2"),
        "the credential reached the UI tree: {encoded}"
    );
    assert!(encoded.contains(REDACTED), "{encoded}");
    let login = &value["children"][1];
    assert_eq!(login["node"], "ui/login");
    assert_eq!(login["role"], "password text");
    assert_eq!(login["name"], REDACTED);
    assert_eq!(login["redacted"], true);
    Ok(())
}

// -------------------------------------------------------------- postconditions

#[test]
fn an_action_that_was_delivered_but_not_confirmed_is_ok_false()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: an adapter that answered `ok` from
    // its own optimism. This bridge takes every command and applies none, so the
    // command is *delivered* and its postcondition does not hold. `ok` is
    // `post.satisfied` and nothing else, so it is false, and `observed` names what
    // the world actually held.
    let (_workspace, apps) = registry(
        "app-engine-unconfirmed",
        Arc::new(Variant {
            lazy: true,
            ..Variant::new()
        }) as Arc<dyn Bridge>,
    )?;
    let acted = apps
        .act(
            &Open,
            &act(
                "set_component",
                &[
                    ("entity", text("player")),
                    ("component", text("Health")),
                    ("field", text("hp")),
                    ("value", Value::from(3)),
                ],
            ),
        )
        .map_err(|error| error.to_string())?;
    assert_eq!(acted.via, ActVia::Element, "the command was delivered");
    assert!(!acted.post.satisfied, "the world still holds 10");
    assert_eq!(acted.post.expect, "3");
    assert_eq!(acted.post.observed, "10");
    assert!(
        !acted.ok,
        "a delivered command whose postcondition failed is not ok"
    );
    Ok(())
}

// ------------------------------------------------------------------- refusals

#[test]
fn an_action_the_project_does_not_allow_is_refused_twice() -> Result<(), Box<dyn std::error::Error>>
{
    // `engine.control` is a per-project allowlist, so a project that has no
    // dialogue refuses `say` even though the adapter implements it. Both layers
    // are checked: the registry reads `describe`, and the adapter checks its own
    // schema, because a caller can reach an adapter directly.
    let narrow = || {
        Arc::new(Variant {
            allow: Some(vec![
                String::from("set_component"),
                String::from("set_input"),
                String::from("spawn"),
            ]),
            ..Variant::new()
        }) as Arc<dyn Bridge>
    };
    let (_workspace, apps) = registry("app-engine-allowlist", narrow())?;
    let described = apps
        .describe(&Open, "yard")
        .map_err(|error| error.to_string())?;
    assert_eq!(described.actions, ["set_component", "set_input", "spawn"]);
    let refused = apps.act(&Open, &act("say", &[("line", text("hello"))]));
    assert!(
        matches!(refused, Err(AppError::UndeclaredAction { ref declared, .. }) if !declared.contains(&String::from("say"))),
        "unexpected: {refused:?}"
    );

    // And the adapter's own check, reached without the registry.
    let workspace = replen_base::replen_testkit::TempDir::new("app-engine-allowlist-direct")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let adapter = EngineAdapter::new(narrow(), store);
    let refused = adapter.act(&act("say", &[("line", text("hello"))]));
    assert!(
        matches!(refused, Err(AppError::UndeclaredAction { ref declared, .. }) if !declared.contains(&String::from("say"))),
        "unexpected: {refused:?}"
    );
    Ok(())
}

#[test]
fn a_component_field_the_project_does_not_declare_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // No arbitrary reflection: a command names an existing component, an existing
    // field and a value of that field's declared type, and a credential is
    // neither readable nor writable. Each of these is `invalid_params` naming what
    // is declared, before the bridge is asked.
    let (_workspace, _engine, adapter) = reference("app-engine-typed")?;
    let cases = [
        (
            "an undeclared component",
            vec![
                ("entity", text("player")),
                ("component", text("Inventory")),
                ("field", text("gold")),
                ("value", Value::from(1)),
            ],
        ),
        (
            "an undeclared field",
            vec![
                ("entity", text("player")),
                ("component", text("Health")),
                ("field", text("mana")),
                ("value", Value::from(1)),
            ],
        ),
        (
            "a value of the wrong type",
            vec![
                ("entity", text("player")),
                ("component", text("Health")),
                ("field", text("hp")),
                ("value", text("seven")),
            ],
        ),
        (
            "a credential",
            vec![
                ("entity", text("login")),
                ("component", text("Account")),
                ("field", text("password")),
                ("value", text("hunter3")),
            ],
        ),
    ];
    for (label, args) in cases {
        let refused = adapter.act(&act("set_component", &args));
        assert!(
            matches!(refused, Err(AppError::InvalidArgument { .. })),
            "{label} was accepted: {refused:?}"
        );
    }

    // An axis and a dialogue line are closed sets too, and a spawn cannot reuse an
    // id or smuggle a path.
    assert!(matches!(
        adapter.act(&act(
            "set_input",
            &[("axis", text("jump")), ("value", Value::from(1))]
        )),
        Err(AppError::InvalidArgument { .. })
    ));
    assert!(matches!(
        adapter.act(&act("say", &[("line", text("goodbye"))])),
        Err(AppError::InvalidArgument { .. })
    ));
    assert!(
        matches!(
            adapter.act(&act(
                "spawn",
                &[("tag", text("prop")), ("name", text("crate-1"))]
            )),
            Err(AppError::Failed { .. })
        ),
        "the engine refuses a duplicate id"
    );
    assert!(matches!(
        adapter.act(&act(
            "spawn",
            &[("tag", text("prop")), ("name", text("a/b"))]
        )),
        Err(AppError::InvalidArgument { .. })
    ));
    assert!(
        matches!(
            adapter.act(&act(
                "spawn",
                &[
                    ("tag", text("prop")),
                    ("name", text("crate-3")),
                    ("x", text("six")),
                ]
            )),
            Err(AppError::InvalidArgument { .. })
        ),
        "a coordinate that is not a number is refused, not read as the origin"
    );
    Ok(())
}

#[test]
fn an_inspect_path_that_names_nothing_is_refused_with_the_forms() {
    let (_workspace, _engine, adapter) = match reference("app-engine-path") {
        Ok(triple) => triple,
        Err(error) => panic!("{error}"),
    };
    for path in [
        String::from("/nobody"),
        String::from("/player/Inventory"),
        String::from("/player/Health/hp"),
    ] {
        let refused = adapter.inspect(&AppInspect {
            target: String::from("yard"),
            path: Some(path.clone()),
            ..AppInspect::default()
        });
        match refused {
            Err(AppError::InvalidArgument { field, reason }) => {
                assert_eq!(field, "path");
                assert!(reason.contains(&path), "{reason}");
            }
            other => panic!("`{path}` was accepted: {other:?}"),
        }
    }
}

#[test]
fn a_realtime_engine_says_so_and_refuses_step_and_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    // A realtime-only engine cannot be advanced and cannot promise that the same
    // inputs reach the same state, so it refuses both verbs by name. That refusal
    // is how a flow is marked non-reproducible: there is no artifact claiming
    // otherwise.
    let bridge = Arc::new(Variant {
        mode: StepMode::Realtime,
        ..Variant::new()
    }) as Arc<dyn Bridge>;
    let (_workspace, apps) = registry("app-engine-realtime", bridge)?;
    let hello = apps
        .targets()
        .map_err(|error| error.to_string())?
        .first()
        .map(|target| target.step_mode)
        .ok_or("one target")?;
    assert_eq!(hello, StepMode::Realtime);
    let described = apps
        .describe(&Open, "yard")
        .map_err(|error| error.to_string())?;
    assert!(
        !described.hello.capabilities.contains(&String::from("step")),
        "a verb a target cannot honour is not declared: {:?}",
        described.hello.capabilities
    );
    let stepped = apps.step(
        &Open,
        &AppStep {
            target: String::from("yard"),
            ticks: 1,
        },
    );
    assert!(
        matches!(
            stepped,
            Err(AppError::NotSteppable {
                step_mode: StepMode::Realtime,
                ..
            })
        ),
        "unexpected: {stepped:?}"
    );
    let taken = apps.snapshot(
        &Open,
        &AppSnapshot {
            target: String::from("yard"),
        },
    );
    assert!(
        matches!(taken, Err(AppError::Unsupported { ref verb, .. }) if verb == "snapshot"),
        "unexpected: {taken:?}"
    );
    // And the third verb the mode decides. The seam has no event source to wait
    // on, so a realtime target refuses `wait_for` rather than polling a world it
    // cannot pause - `docs/app-adapter.md` states the rule, and deleting the
    // block in `EngineAdapter::wait_for` reds this assertion.
    let waited = apps.wait_for(
        &Open,
        &AppWaitFor {
            target: String::from("yard"),
            predicate: Predicate {
                on: PredicateOn::Tree,
                expect: String::from("Guard"),
            },
            deadline_ms: 100,
        },
    );
    assert!(
        matches!(waited, Err(AppError::Unsupported { ref verb, .. }) if verb == "wait_for"),
        "a realtime target answered a wait: {waited:?}"
    );
    Ok(())
}

#[test]
fn a_level_that_is_not_loaded_answers_absent() -> Result<(), Box<dyn std::error::Error>> {
    // A target with no scene is not an empty scene: `absent` carries the reason,
    // and the level says the caller must fall back to pixels. An empty tree would
    // read as a level with nothing in it.
    let workspace = replen_base::replen_testkit::TempDir::new("app-engine-absent")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let adapter = EngineAdapter::new(
        Arc::new(Variant {
            no_level: true,
            ..Variant::new()
        }),
        store,
    );
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert!(!tree.has_tree());
    assert_eq!(tree.level, Coupling::Pixels);
    assert_eq!(tree.nodes.len(), 0);
    assert_eq!(tree.absent.as_deref(), Some("no level is loaded"));
    let observed = adapter.observe(&AppObserve {
        target: String::from("yard"),
        what: Observation::UiTree,
    });
    assert!(
        matches!(observed, Err(AppError::Failed { .. })),
        "a UI tree with no level is a refusal, not an empty tree: {observed:?}"
    );
    Ok(())
}

#[test]
fn every_field_type_renders_and_a_bool_is_not_a_number() -> Result<(), Box<dyn std::error::Error>> {
    // The field node's `role` is the value's type, and its `name` is the
    // rendering: the protocol's node has no value member, which
    // `docs/app-adapter.md` records as a gap. A boolean and a number must not be
    // readable as each other.
    let (_workspace, _engine, adapter) = reference("app-engine-types")?;
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("yard"),
            path: Some(String::from("/player/Health")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    let alive = node(&tree.nodes, "/player/Health/alive").ok_or("health has `alive`")?;
    assert_eq!(alive.role, "bool");
    assert_eq!(alive.name, "alive = true");
    assert_eq!(FieldValue::Bool(true).type_word(), "bool");
    assert_eq!(FieldValue::Int(1).render(), "1");
    Ok(())
}

#[test]
fn the_reference_plugin_exposes_no_file_system_and_no_reflection() {
    // The GDScript under `examples/engine-adapter/` is the engine-side half, and
    // this gate cannot compile it. What it can check is the claim that matters:
    // the plugin's vocabulary holds no file access, no process access and no
    // reflection by name, so "the bridge never exposes the file system, the OS or
    // arbitrary reflection" is a fact about the file rather than an intention.
    let plugin = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("..")
        .join("..")
        .join("examples")
        .join("engine-adapter")
        .join("addons")
        .join("engine_bridge")
        .join("engine_bridge.gd");
    let text = match std::fs::read_to_string(&plugin) {
        Ok(text) => text,
        Err(error) => panic!("{}: {error}", plugin.display()),
    };
    for forbidden in [
        "FileAccess",
        "DirAccess",
        "ResourceLoader",
        "OS.",
        "get_property_list",
        ".get(",
        ".set(",
    ] {
        assert!(
            !text.contains(forbidden),
            "the reference plugin carries `{forbidden}`, which the bridge must never expose"
        );
    }
    for command in ["spawn", "set_component", "set_input", "say", "step"] {
        assert!(
            text.contains(command),
            "the plugin does not dispatch `{command}`, which the adapter offers"
        );
    }
}

#[test]
fn the_scene_and_the_registry_agree_about_the_target() -> Result<(), Box<dyn std::error::Error>> {
    // `Apps` resolves a target by asking each adapter for its list, so a target
    // the adapter names and a target the engine answers for must be the same word.
    let (_workspace, apps) = registry(
        "app-engine-registry",
        Arc::new(HeadlessEngine::new()) as Arc<dyn Bridge>,
    )?;
    let targets = apps.targets().map_err(|error| error.to_string())?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].kind, "engine");
    assert_eq!(
        targets[0].capabilities,
        ["act", "inspect", "observe", "snapshot", "step"]
    );
    let unknown = apps.inspect(
        &Open,
        &AppInspect {
            target: String::from("courtyard"),
            ..AppInspect::default()
        },
    );
    assert!(
        matches!(unknown, Err(AppError::UnknownTarget { .. })),
        "unexpected: {unknown:?}"
    );
    Ok(())
}

#[test]
fn an_argument_the_action_does_not_take_is_ignored() {
    // `AppAct` carries a named map, so an argument the action does not take is
    // not an error at the protocol's layer - the action's own parse decides. This
    // is the one place a caller can send a key nothing reads, and the postcondition
    // still comes from the world.
    let (_workspace, _engine, adapter) = match reference("app-engine-extra-arg") {
        Ok(triple) => triple,
        Err(error) => panic!("{error}"),
    };
    let acted = adapter.act(&AppAct {
        target: String::from("yard"),
        action: String::from("say"),
        args: BTreeMap::from([
            (String::from("line"), text("hello")),
            (String::from("volume"), Value::from(3)),
        ]),
    });
    assert!(
        matches!(acted, Ok(ref acted) if acted.ok),
        "unexpected: {acted:?}"
    );
}

#[test]
fn the_trace_row_is_the_shape_the_plugin_emits() -> Result<(), Box<dyn std::error::Error>> {
    // The plugin under `examples/engine-adapter` appends `{"tick": ..., "actions":
    // [...]}` to its history, and `Bridge::trace` answers `Vec<TraceRow>`. The two
    // must be one shape: a row the adapter's own type cannot read is a reference
    // plugin that cannot answer the verb it exists to demonstrate. `trace-row.json`
    // is the sample the plugin is written against, and this test pins both
    // directions - the sample deserialises into the type, and the type serialises
    // back to the same members - then reads the plugin's literal, so a row that
    // gains or loses a member on either side is a red test.
    let sample = std::fs::read_to_string(example("trace-row.json"))?;
    let row: TraceRow = serde_json::from_str(&sample)?;
    assert_eq!(row.tick, 4);
    assert_eq!(row.actions, ["spawn prop crate-2"]);

    let encoded = serde_json::to_value(&row)?;
    let members: Vec<&str> = encoded.as_object().map_or_else(Vec::new, |object| {
        object.keys().map(String::as_str).collect()
    });
    assert_eq!(
        members,
        ["actions", "tick"],
        "a trace row is a tick and the commands before it, and nothing else"
    );

    let plugin = std::fs::read_to_string(example("addons/engine_bridge/engine_bridge.gd"))?;
    let mut plugin_keys = trace_row_keys(&plugin);
    plugin_keys.sort();
    assert_eq!(
        plugin_keys, members,
        "the plugin appends a row `TraceRow` cannot read"
    );
    Ok(())
}

/// One path under `examples/engine-adapter`.
fn example(relative: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("..")
        .join("..")
        .join("examples")
        .join("engine-adapter")
        .join(relative)
}

/// The keys of the dictionary literal `_step_once` appends to its history.
///
/// A scanner rather than a regular expression: this is not a path matcher, and the
/// workspace has one grammar for those. It reads the literal the plugin builds, so
/// a row that gains or loses a member is a red test rather than a comment nobody
/// reads. A quoted word counts as a key only when a `:` follows it, which is what
/// keeps `_world["tick"]` - a subscript, not a member - out of the list.
fn trace_row_keys(source: &str) -> Vec<String> {
    let Some(start) = source.find("_history.append({") else {
        return Vec::new();
    };
    let rest = &source[start + "_history.append({".len()..];
    let Some(end) = rest.find("})") else {
        return Vec::new();
    };
    let literal = &rest[..end];
    let mut keys = Vec::new();
    let mut cursor = 0;
    while let Some(open) = literal[cursor..].find('"').map(|offset| cursor + offset) {
        let Some(close) = literal[open + 1..]
            .find('"')
            .map(|offset| open + 1 + offset)
        else {
            break;
        };
        let word = &literal[open + 1..close];
        if literal[close + 1..].trim_start().starts_with(':') {
            keys.push(word.to_owned());
        }
        cursor = close + 1;
    }
    keys
}
