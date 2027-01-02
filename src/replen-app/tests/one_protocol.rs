//! One protocol, proved by every adapter.
//!
//! One implementation is a class; two are a protocol. The desktop adapter is the
//! first, the game-engine adapter is the second, and [`FixtureApp`] here is the
//! third - deliberately trivial, holding a tree in memory and answering the same
//! eight verbs - so that the claim "one adapter protocol" is checked rather than
//! asserted. [`conformance`] is the whole of it: a function that knows nothing
//! about a desktop, a bus, a cassette or a scene, and runs every adapter through
//! the same expectations.
//!
//! This is the test that goes red when the trait leaks a desktop assumption. Add
//! a method to [`Adapter`] that only a window can answer, and `FixtureApp` stops
//! compiling; give a verb a result shape that only AT-SPI can fill, and the
//! conformance run stops passing.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::collections::BTreeMap;
use std::sync::Arc;

use replen_base::replen_app::CONTROL_ACTION;
use replen_base::replen_app::adapter::{Adapter, AppError};
use replen_base::replen_app::apps::{Apps, Denial, Gate, SystemClock};
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::browser::BrowserAdapter;
use replen_base::replen_app::browser::cassette::{BrowserCassette, CassetteSession};
use replen_base::replen_app::browser::policy::NetworkPolicy;
use replen_base::replen_app::browser::profile::Profile;
use replen_base::replen_app::browser::session::BrowserSession;
use replen_base::replen_app::cassette::{Cassette, CassetteBus};
use replen_base::replen_app::desktop::DesktopAdapter;
use replen_base::replen_app::engine::headless::HeadlessEngine;
use replen_base::replen_app::engine::{Bridge, EngineAdapter};
use replen_base::replen_proto::Value;
use replen_base::replen_proto::app::{
    ActVia, AppAct, AppActed, AppDescribed, AppHello, AppInspect, AppNode, AppObserve, AppObserved,
    AppPostcondition, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree,
    AppWaitFor, AppWaited, Coupling, Observation, Predicate, PredicateOn, StepMode,
};

// ----------------------------------------------------------- the fixture adapter

/// A fixture application: one window with a counter and a button, in memory.
///
/// It is a second adapter and it is deliberately trivial. What it does not have
/// is as important as what it has: no bus, no display, no artifact store, no
/// accessibility vocabulary. It answers the protocol's eight verbs out of one
/// field - whether the button has been pressed - which is the shape every adapter
/// must be able to take.
#[derive(Debug, Default)]
pub struct FixtureApp {
    pressed: std::sync::atomic::AtomicBool,
}

impl FixtureApp {
    /// A fixture whose button has not been pressed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn tree(&self) -> AppTree {
        let mut button = AppNode::leaf("b1", "button", "Press");
        if self.pressed.load(std::sync::atomic::Ordering::Relaxed) {
            button.states.push(String::from("pressed"));
        }
        AppTree {
            target: String::from("fixture"),
            level: Coupling::Tree,
            nodes: vec![button],
            truncated: false,
            absent: None,
            fallback: None,
        }
    }
}

impl Adapter for FixtureApp {
    fn hello(&self) -> AppHello {
        AppHello {
            name: String::from("fixture"),
            version: String::from("0.1.0"),
            kind: String::from("fixture"),
            capabilities: vec![String::from("inspect"), String::from("act")],
            step_mode: StepMode::Pause,
            profile: None,
        }
    }

    fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
        Ok(vec![AppTarget {
            target: String::from("fixture"),
            kind: String::from("fixture"),
            step_mode: StepMode::Pause,
            capabilities: self.hello().capabilities,
        }])
    }

    fn describe(&self, target: &str) -> Result<AppDescribed, AppError> {
        Ok(AppDescribed {
            target: target.to_owned(),
            hello: self.hello(),
            actions: vec![String::from("press")],
            observations: vec![String::from("ui_tree")],
            permissions: vec![String::from(CONTROL_ACTION)],
        })
    }

    fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
        Ok(AppTree {
            target: params.target.clone(),
            ..self.tree()
        })
    }

    fn act(&self, params: &AppAct) -> Result<AppActed, AppError> {
        if params.action != "press" {
            return Err(AppError::UndeclaredAction {
                target: params.target.clone(),
                action: params.action.clone(),
                declared: vec![String::from("press")],
            });
        }
        self.pressed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let post = AppPostcondition::met("state", "pressed");
        Ok(AppActed {
            target: params.target.clone(),
            action: params.action.clone(),
            ok: post.satisfied,
            via: ActVia::Element,
            post,
        })
    }

    fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError> {
        if params.what != Observation::UiTree {
            return Err(AppError::Unsupported {
                target: params.target.clone(),
                verb: params.what.as_str().to_owned(),
                capabilities: vec![String::from("ui_tree")],
            });
        }
        let value = serde_json::to_value(self.tree())
            .map_err(|error| AppError::failed("fixture", error.to_string()))?;
        Ok(AppObserved {
            target: params.target.clone(),
            what: params.what,
            level: Coupling::Tree,
            artifact: None,
            value: Some(value),
        })
    }

    fn step(&self, params: &AppStep) -> Result<AppStepped, AppError> {
        Ok(AppStepped {
            target: params.target.clone(),
            tick: u64::from(params.ticks),
            digest: blake3::hash(&params.ticks.to_be_bytes())
                .to_hex()
                .to_string(),
        })
    }

    fn snapshot(&self, params: &AppSnapshot) -> Result<AppSnapshotTaken, AppError> {
        // A fixture has no file to write, and it says so rather than inventing an
        // artifact: an artifact whose path names nothing is worse than a refusal.
        Err(AppError::Unsupported {
            target: params.target.clone(),
            verb: String::from("snapshot"),
            capabilities: self.hello().capabilities,
        })
    }

    fn wait_for(&self, params: &AppWaitFor) -> Result<AppWaited, AppError> {
        let pressed = self.pressed.load(std::sync::atomic::Ordering::Relaxed);
        Ok(AppWaited {
            target: params.target.clone(),
            satisfied: params.predicate.expect == "pressed" && pressed,
            waited_ms: 0,
            level: Coupling::Tree,
        })
    }
}

// -------------------------------------------------------------- the conformance

/// A gate that allows everything: the conformance run is about the protocol, and
/// the gate has its own tests.
struct Open;

impl Gate for Open {
    fn control(&self, _target: &str) -> Result<(), Denial> {
        Ok(())
    }
}

/// Run every adapter through the same eight expectations.
///
/// The function names no desktop, no bus, no cassette and no scene. It is the
/// protocol's own checklist, and it is the reason more than one adapter exists in
/// this crate: if a verb's shape only one implementation could fill, this stops
/// being true.
///
/// # What this cannot catch, and what it can
///
/// A method added to [`Adapter`] with a **default body** compiles and leaves this
/// run green: `FixtureApp` inherits the default, answers it, and nothing asks
/// whether the answer means anything. Only a **required** method reds here,
/// because only a required one fails to compile. That is the limit of a trait as
/// a conformance test, and it is why the protocol's shape is also pinned where
/// the shape lives - the method table in `replen-proto`, the param types, and the
/// `Artifact` member list.
///
/// What it does catch is a *value* only one adapter can produce. A snapshot's
/// path is checked against the workspace rather than against a desktop's idea of
/// one, so an adapter that answered `/etc/passwd` fails here instead of passing
/// because the desktop happened to answer a relative path.
fn conformance(adapter: &dyn Adapter) -> Result<(), String> {
    let hello = adapter.hello();
    if hello.name.is_empty() || hello.version.is_empty() || hello.kind.is_empty() {
        return Err(String::from("hello must name the adapter and its version"));
    }
    if hello.capabilities.is_empty() {
        return Err(String::from("an adapter declares at least one capability"));
    }
    let targets = adapter
        .targets()
        .map_err(|error| format!("targets: {error}"))?;
    if targets.is_empty() {
        return Err(String::from("an adapter with no targets is not registered"));
    }
    for target in &targets {
        conformance_target(adapter, &hello, target)?;
    }
    Ok(())
}

/// The expectations one target must meet, run by [`conformance`].
fn conformance_target(
    adapter: &dyn Adapter,
    hello: &AppHello,
    target: &AppTarget,
) -> Result<(), String> {
    if target.step_mode != hello.step_mode {
        return Err(format!(
            "`{}` reports `{}` but the adapter says `{}`",
            target.target,
            target.step_mode.as_str(),
            hello.step_mode.as_str()
        ));
    }
    let described = adapter
        .describe(&target.target)
        .map_err(|error| format!("describe: {error}"))?;
    if described.target != target.target {
        return Err(String::from("describe answers for a different target"));
    }
    if described.actions.is_empty() {
        return Err(format!("`{}` declares no action", target.target));
    }
    if !described
        .permissions
        .iter()
        .any(|permission| permission == CONTROL_ACTION)
    {
        return Err(format!(
            "`{}` does not declare `{CONTROL_ACTION}`: a target that declares no permission is one nobody may drive",
            target.target
        ));
    }

    conformance_tree(adapter, target)
}

/// The tree half of [`conformance_target`]: what `inspect` must answer, and what
/// the rest of the run needs from it.
fn conformance_tree(adapter: &dyn Adapter, target: &AppTarget) -> Result<(), String> {
    let tree = adapter
        .inspect(&AppInspect {
            target: target.target.clone(),
            ..AppInspect::default()
        })
        .map_err(|error| format!("inspect: {error}"))?;
    if tree.target != target.target {
        return Err(String::from("inspect answers for a different target"));
    }
    if tree.has_tree() == tree.absent.is_some() {
        return Err(String::from(
            "a tree either has nodes or names why it is absent",
        ));
    }
    if tree.has_tree() && tree.nodes.is_empty() {
        return Err(String::from("a published tree has at least one node"));
    }
    if !tree.has_tree() {
        // A target that publishes no tree is a target the caller must fall back
        // to pixels for, so the level says so and there is nothing to act on.
        // The rest of the checks need a tree; refusing to run them is not a
        // weaker conformance, it is the right one.
        if tree.level != Coupling::Pixels {
            return Err(format!(
                "`{}` publishes no tree but reports level `{}`",
                target.target,
                tree.level.as_str()
            ));
        }
        if !tree.nodes.is_empty() {
            return Err(String::from("an absent tree carries no nodes"));
        }
        return Ok(());
    }

    // `act` returns a typed postcondition, and `ok` is that postcondition.
    let described = adapter
        .describe(&target.target)
        .map_err(|error| format!("describe: {error}"))?;
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("b1")));
    match adapter.act(&AppAct {
        target: target.target.clone(),
        action: described.actions[0].clone(),
        args,
    }) {
        Ok(acted) => {
            if acted.ok != acted.post.satisfied {
                return Err(String::from(
                    "`ok` must be the postcondition and nothing else",
                ));
            }
            if acted.post.check.is_empty() {
                return Err(String::from("a postcondition names what it checked"));
            }
        }
        // An adapter may refuse the first action when the target has nothing
        // to act on; what it may not do is acknowledge without a check.
        Err(AppError::Denied { .. }) => return Err(String::from("the gate is open here")),
        Err(_) => {}
    }

    // A wait is bounded and answers with the level it read at.
    let waited = adapter
        .wait_for(&AppWaitFor {
            target: target.target.clone(),
            predicate: Predicate {
                on: PredicateOn::Tree,
                expect: String::from("pressed"),
            },
            deadline_ms: 50,
        })
        .map_err(|error| format!("wait_for: {error}"))?;
    if waited.target != target.target {
        return Err(String::from("wait_for answers for a different target"));
    }

    // A verb the target does not offer is a refusal, never an empty value. The
    // check reads the target's own declaration rather than naming one observation
    // as unofferable: the desktop offers a `ui_tree` and an engine offers a
    // `trace`, so a hard-coded example would be one adapter's fact asserted about
    // every adapter.
    for what in [
        Observation::Screenshot,
        Observation::Dom,
        Observation::UiTree,
        Observation::Console,
        Observation::Network,
        Observation::Trace,
    ] {
        if described
            .observations
            .iter()
            .any(|name| name == what.as_str())
        {
            continue;
        }
        match adapter.observe(&AppObserve {
            target: target.target.clone(),
            what,
        }) {
            Ok(_) => {
                return Err(format!(
                    "`{}` answered a `{}` it does not declare",
                    target.target,
                    what.as_str()
                ));
            }
            Err(AppError::Unsupported { .. } | AppError::Failed { .. }) => {}
            Err(other) => return Err(format!("unexpected refusal: {other}")),
        }
    }

    conformance_artifact(adapter, target)
}

/// The artifact check: an adapter's path is workspace-relative and stays inside
/// it.
///
/// An adapter that answered `/etc/passwd` - or `../../secrets` - is refused here,
/// which is the one check a second adapter can make about a value the desktop
/// produces.
fn conformance_artifact(adapter: &dyn Adapter, target: &AppTarget) -> Result<(), String> {
    let Ok(taken) = adapter.snapshot(&AppSnapshot {
        target: target.target.clone(),
    }) else {
        // An adapter that cannot snapshot is not an adapter that lies about
        // where it writes.
        return Ok(());
    };
    if taken.artifact.path.starts_with('/') {
        return Err(format!(
            "`{}` answered an absolute artifact path: {}",
            target.target, taken.artifact.path
        ));
    }
    if taken
        .artifact
        .path
        .split('/')
        .any(|part| part == ".." || part == ".")
    {
        return Err(format!(
            "`{}` answered an artifact path that leaves the workspace: {}",
            target.target, taken.artifact.path
        ));
    }
    if taken.artifact.bytes == 0 {
        return Err(format!(
            "`{}` answered an empty snapshot artifact",
            target.target
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ the tests

#[test]
fn the_fixture_adapter_satisfies_the_protocol() -> Result<(), String> {
    conformance(&FixtureApp::new())
}

#[test]
fn the_desktop_adapter_satisfies_the_same_protocol() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = replen_base::replen_testkit::TempDir::new("app-conformance")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let adapter = DesktopAdapter::new(Arc::new(fixture_bus()?), store);
    conformance(&adapter).map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

#[test]
fn the_browser_adapter_satisfies_the_same_protocol() -> Result<(), Box<dyn std::error::Error>> {
    // The fourth adapter, through the same eight verbs. The fixture is the
    // recorded page the flow test replays; the conformance run knows nothing
    // about a browser, a BiDi session or a cassette.
    let workspace = replen_base::replen_testkit::TempDir::new("app-conformance-browser")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-conformance")?;
    let fixture = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("tests")
        .join("fixtures")
        .join("browser.cassette.json");
    let session = Arc::new(CassetteSession::new(BrowserCassette::read(&fixture)?)?);
    let adapter = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        None,
        store,
        profile,
        NetworkPolicy::new(["127.0.0.1:8080"])?,
    )?;
    conformance(&adapter).map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

#[test]
fn the_engine_adapter_satisfies_the_same_protocol() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = replen_base::replen_testkit::TempDir::new("app-conformance-engine")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let adapter = EngineAdapter::new(Arc::new(HeadlessEngine::new()) as Arc<dyn Bridge>, store);
    conformance(&adapter).map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

#[test]
fn one_registry_drives_every_adapter_through_the_same_verbs()
-> Result<(), Box<dyn std::error::Error>> {
    // The registry is the daemon's, and it knows nothing about which adapter
    // answers: three adapters, three targets, one gate, one set of verbs.
    let workspace = replen_base::replen_testkit::TempDir::new("app-three-adapters")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let engine_store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("engine"),
    )?;
    let mut apps = Apps::new().with_clock(Arc::new(SystemClock));
    apps.register(Arc::new(FixtureApp::new()));
    apps.register(Arc::new(DesktopAdapter::new(
        Arc::new(fixture_bus()?),
        store,
    )));
    apps.register(Arc::new(EngineAdapter::new(
        Arc::new(HeadlessEngine::new()) as Arc<dyn Bridge>,
        engine_store,
    )));

    let targets = apps.targets().map_err(|error| error.to_string())?;
    let names: Vec<&str> = targets
        .iter()
        .map(|target| target.target.as_str())
        .collect();
    assert_eq!(
        names,
        ["fixture", "window", "yard"],
        "every adapter answers, in name order"
    );

    // Two targets are steppable and the window is not: the mode is the target's,
    // and the same registry answers `step` for two and refuses it for the third.
    for target in ["fixture", "yard"] {
        let stepped = apps
            .step(
                &Open,
                &AppStep {
                    target: String::from(target),
                    ticks: 3,
                },
            )
            .map_err(|error| error.to_string())?;
        assert_eq!(stepped.tick, 3, "`{target}` is steppable");
        assert_eq!(stepped.digest.len(), 64, "`{target}` answers a digest");
    }
    let refused = apps
        .step(
            &Open,
            &AppStep {
                target: String::from("window"),
                ticks: 1,
            },
        )
        .err()
        .ok_or("a real-time window was stepped")?;
    assert!(
        matches!(refused, AppError::NotSteppable { .. }),
        "unexpected: {refused:?}"
    );
    Ok(())
}

#[test]
fn a_gate_that_refuses_reaches_every_verb_and_every_adapter()
-> Result<(), Box<dyn std::error::Error>> {
    // One chokepoint: there is no verb that skips the gate, and no adapter that
    // can be reached around it.
    struct Closed;
    impl Gate for Closed {
        fn control(&self, target: &str) -> Result<(), Denial> {
            Err(Denial::new(target, "no rule allows app.control here"))
        }
    }

    let workspace = replen_base::replen_testkit::TempDir::new("app-gate-closed")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("out"),
    )?;
    let engine_store = ArtifactStore::new(
        workspace.path(),
        workspace.path().join(WORKSPACE_MARKER).join("engine"),
    )?;
    let mut apps = Apps::new();
    apps.register(Arc::new(FixtureApp::new()));
    apps.register(Arc::new(DesktopAdapter::new(
        Arc::new(fixture_bus()?),
        store,
    )));
    apps.register(Arc::new(EngineAdapter::new(
        Arc::new(HeadlessEngine::new()) as Arc<dyn Bridge>,
        engine_store,
    )));

    for target in ["fixture", "window", "yard"] {
        assert!(matches!(
            apps.describe(&Closed, target),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.inspect(
                &Closed,
                &AppInspect {
                    target: target.to_owned(),
                    ..AppInspect::default()
                }
            ),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.act(
                &Closed,
                &AppAct {
                    target: target.to_owned(),
                    action: String::from("press"),
                    args: BTreeMap::new(),
                }
            ),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.step(
                &Closed,
                &AppStep {
                    target: target.to_owned(),
                    ticks: 1,
                }
            ),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.snapshot(
                &Closed,
                &AppSnapshot {
                    target: target.to_owned(),
                }
            ),
            Err(AppError::Denied { .. })
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ the bus

/// A recorded window with a button, for the conformance run.
fn fixture_bus() -> Result<CassetteBus, Box<dyn std::error::Error>> {
    let document = r#"{
      "version": 1,
      "applications": [{"app": "window", "name": "Window"}],
      "trees": {
        "window": {
          "path": "/",
          "role": "frame",
          "name": "Window",
          "children": [
            {"path": "/b1", "role": "push button", "name": "Press",
             "states": [], "actions": ["click"]}
          ]
        }
      },
      "invocations": [
        {"app": "window", "path": "/b1", "action": "click",
         "effect": {"add_state": "pressed"}}
      ]
    }"#;
    Ok(CassetteBus::new(Cassette::parse(document)?)?)
}
