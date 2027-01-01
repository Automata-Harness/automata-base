//! The desktop adapter's whole flow, replayed from a cassette with no display.
//!
//! The offline gate has no session bus, no display and no application, so this
//! file is what makes the desktop adapter's behaviour a claim rather than a
//! design: the same adapter, the same registry and the same gate the daemon uses,
//! with the bus replaced by a recording. Connect, inspect, act, postcondition,
//! screenshot artifact - and the three refusals the item names: an undeclared
//! action, a target with no tree, and a password field.
//!
//! # The cassette
//!
//! `fixtures/desktop.cassette.json` is a recording a human can read in a diff: a
//! window with a text entry, a button and a password field, plus the two
//! invocations the flow uses. [`CassetteBus::finish`] fails when a recorded
//! invocation was never asked for, so a stale line in the recording is a red test
//! rather than a recording that no longer records anything.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use replen_base::replen_app::adapter::{Adapter, AppError};
use replen_base::replen_app::apps::{Apps, Clock, Denial, Gate, SystemClock};
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::cassette::{Cassette, CassetteBus};
use replen_base::replen_app::desktop::DesktopAdapter;
use replen_base::replen_proto::Value;
use replen_base::replen_proto::app::{
    ActVia, AppAct, AppInspect, AppObserve, AppSnapshot, AppStep, AppTree, Coupling, Observation,
    Predicate, PredicateOn, StepMode,
};

/// The cassette, as the file the gate reads.
fn cassette_path() -> PathBuf {
    fixture("desktop.cassette.json")
}

/// One fixture file, by name.
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// A gate that allows every target: the gate's own refusal is
/// `one_protocol.rs`'s and the daemon's, and this file is about the adapter.
struct Open;

impl Gate for Open {
    fn control(&self, _target: &str) -> Result<(), Denial> {
        Ok(())
    }
}

/// The adapter over the recorded bus, the store its bytes land in, and the bus
/// itself so a test can ask it what the run consumed.
fn adapter(
    label: &str,
) -> Result<
    (
        replen_base::replen_testkit::TempDir,
        DesktopAdapter,
        Arc<CassetteBus>,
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
    let bus = Arc::new(CassetteBus::read(&cassette_path())?);
    Ok((
        workspace,
        DesktopAdapter::new(
            Arc::clone(&bus) as Arc<dyn replen_base::replen_app::desktop::Bus>,
            store,
        ),
        bus,
    ))
}

/// One registry over the recorded desktop, for the deadline test.
fn apps(
    label: &str,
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
    let bus = CassetteBus::read(&cassette_path())?;
    let mut apps = Apps::new().with_clock(Arc::new(SystemClock));
    apps.register(Arc::new(DesktopAdapter::new(Arc::new(bus), store)));
    Ok((workspace, apps))
}

#[test]
fn the_recorded_desktop_is_readable_and_names_its_version() -> Result<(), Box<dyn std::error::Error>>
{
    let cassette = Cassette::read(&cassette_path())?;
    assert_eq!(
        cassette.version,
        replen_base::replen_app::cassette::CASSETTE_VERSION
    );
    assert_eq!(cassette.applications.len(), 2);
    assert_eq!(cassette.applications[0].app, "fixture");
    assert_eq!(
        cassette.absent.keys().collect::<Vec<_>>(),
        ["canvas"],
        "one recorded window publishes no tree"
    );
    Ok(())
}

#[test]
fn connect_inspect_act_postcondition_screenshot() -> Result<(), Box<dyn std::error::Error>> {
    let (workspace, adapter, bus) = adapter("app-desktop-flow")?;

    // Connect: the adapter says what it is and what it can reach.
    let hello = adapter.hello();
    assert_eq!(hello.kind, "desktop");
    assert_eq!(hello.step_mode, StepMode::Realtime);
    let targets = adapter.targets().map_err(|error| error.to_string())?;
    let names: Vec<&str> = targets
        .iter()
        .map(|target| target.target.as_str())
        .collect();
    assert_eq!(names, ["canvas", "fixture"], "both recorded windows");
    let described = adapter
        .describe("fixture")
        .map_err(|error| error.to_string())?;
    assert_eq!(described.actions, ["click", "focus", "point", "set_text"]);
    assert_eq!(described.observations, ["screenshot", "ui_tree"]);
    assert_eq!(
        described.permissions,
        [replen_base::replen_app::CONTROL_ACTION],
        "a target that declares no permission is one nobody may drive"
    );

    // Inspect: the tree, at the structured level, with the two fields the flow
    // acts on.
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(tree.level, Coupling::Tree);
    assert!(tree.has_tree());
    let root = tree.nodes.first().ok_or("the recording has a root")?;
    assert_eq!(root.role, "frame");
    let entry = root
        .children
        .iter()
        .find(|node| node.node == "/entry")
        .ok_or("the recording has a text entry")?;
    assert_eq!(entry.name, "Amount");

    // Act: an element action, with a postcondition the target's own state
    // answered.
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/entry")));
    args.insert(String::from("text"), Value::String(String::from("7")));
    let acted = adapter
        .act(&AppAct {
            target: String::from("fixture"),
            action: String::from("set_text"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(acted.via, ActVia::Element, "no coordinate was used");
    assert_eq!(acted.post.check, "value");
    assert_eq!(acted.post.expect, "7");
    assert_eq!(acted.post.observed, "7");
    assert!(acted.ok, "the postcondition held: {:?}", acted.post);

    // And a click, whose postcondition is a state the element gained.
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/ok")));
    let clicked = adapter
        .act(&AppAct {
            target: String::from("fixture"),
            action: String::from("click"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(clicked.post.check, "state");
    assert!(clicked.post.observed.contains("pressed"));
    assert!(clicked.ok);

    screenshot_artifact(&workspace, &adapter)?;

    // The password field: the comparison is on the value the widget holds, so
    // the caller learns whether it worked, and the answer carries no secret.
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/secret")));
    args.insert(String::from("text"), Value::String(String::from("hunter2")));
    let acted = adapter
        .act(&AppAct {
            target: String::from("fixture"),
            action: String::from("set_text"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert!(acted.post.satisfied, "{:?}", acted.post);
    assert_eq!(acted.post.observed, replen_base::replen_proto::REDACTED);
    assert!(
        !serde_json::to_string(&acted)?.contains("hunter2"),
        "the frame carries no password value"
    );

    // A tree observation is a value, not a file, and says which level answered.
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("fixture"),
            what: Observation::UiTree,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(observed.level, Coupling::Tree);
    assert!(observed.value.is_some());
    assert!(observed.artifact.is_none());

    // Every invocation the recording holds was asked for. A row added to
    // `tests/fixtures/desktop.cassette.json` and never used reddens here, which
    // is the only thing that makes "a stale line is a red test" true.
    bus.finish()?;
    Ok(())
}

/// The screenshot half of the flow: an artifact with a digest and a length, and
/// the bytes on disk.
fn screenshot_artifact(
    workspace: &replen_base::replen_testkit::TempDir,
    adapter: &DesktopAdapter,
) -> Result<(), Box<dyn std::error::Error>> {
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("fixture"),
            what: Observation::Screenshot,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(observed.level, Coupling::Pixels);
    let artifact = observed.artifact.ok_or("a screenshot is an artifact")?;
    assert_eq!(artifact.kind, "screenshot");
    assert_eq!(artifact.media, "image/png");
    assert_eq!(artifact.bytes, 8);
    assert_eq!(
        artifact.digest,
        blake3::hash(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
            .to_hex()
            .to_string()
    );
    assert!(
        !artifact.path.starts_with('/'),
        "the path is workspace-relative: {}",
        artifact.path
    );
    let on_disk = workspace.path().join(&artifact.path);
    assert_eq!(std::fs::read(on_disk)?.len(), 8);
    assert!(
        observed.value.is_none(),
        "a screenshot answers bytes, not a document"
    );

    Ok(())
}

#[test]
fn a_password_value_cannot_reach_an_artifact_file() -> Result<(), Box<dyn std::error::Error>> {
    // The security case, and it reads the bytes rather than the value it was
    // given. `snapshot` writes a file, so a redaction that lives only on the
    // inspect path leaves the password in that file - a probe found exactly
    // that, and no test read the artifact. This one does.
    let (workspace, adapter, _bus) = adapter("app-desktop-snapshot-secret")?;
    let taken = adapter
        .snapshot(&AppSnapshot {
            target: String::from("fixture"),
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(taken.artifact.kind, "snapshot");
    let path = workspace.path().join(&taken.artifact.path);
    let bytes = std::fs::read(&path)?;
    let text = String::from_utf8(bytes)?;
    assert!(
        !text.contains("hunter2"),
        "the password value reached the artifact file: {text}"
    );
    assert!(
        text.contains(replen_base::replen_proto::REDACTED),
        "the field is still there, redacted: {text}"
    );
    // And the node is still named, so a replay can tell a password field from a
    // gap in the recording.
    assert!(text.contains("password text"), "{text}");

    // The same invariant on the digest the artifact carries: it is the hash of
    // the redacted bytes, so a caller cannot confirm a guess by comparing.
    assert_eq!(
        taken.artifact.digest,
        blake3::hash(text.as_bytes()).to_hex().to_string(),
        "the digest describes the bytes that were written"
    );
    Ok(())
}

#[test]
fn a_wait_cannot_probe_a_password_value() -> Result<(), Box<dyn std::error::Error>> {
    // A predicate is caller input, and a `wait_for` whose answer was `true` for
    // a password would be an oracle: the caller learns a secret by asking
    // whether it is there. The wait reads the redacted tree, so a predicate
    // naming a secret never holds.
    let (_workspace, apps) = apps("app-desktop-wait-secret")?;
    let waited = apps
        .wait_for(
            &Open,
            &replen_base::replen_proto::app::AppWaitFor {
                target: String::from("fixture"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("hunter2"),
                },
                deadline_ms: 100,
            },
        )
        .map_err(|error| error.to_string())?;
    assert!(
        !waited.satisfied,
        "a wait on a password value answered `true`, which is an oracle"
    );
    Ok(())
}

#[test]
fn an_action_that_was_delivered_but_not_confirmed_is_ok_false()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: an adapter that answered `ok`
    // from its own optimism. The recording applies `7` to the entry, so a
    // `set_text` asking for `8` is *delivered* - the element carried the action
    // and nothing was refused - and its postcondition does not hold. `ok` is
    // `post.satisfied` and nothing else, so it is false, and `observed` names
    // what the target actually held.
    let (_workspace, adapter, _bus) = adapter("app-desktop-unconfirmed")?;
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/entry")));
    args.insert(String::from("text"), Value::String(String::from("8")));
    let acted = adapter
        .act(&AppAct {
            target: String::from("fixture"),
            action: String::from("set_text"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(acted.via, ActVia::Element, "the action was delivered");
    assert!(!acted.post.satisfied, "the target held 7, not 8");
    assert_eq!(acted.post.expect, "8");
    assert_eq!(acted.post.observed, "7");
    assert!(
        !acted.ok,
        "a delivered action whose postcondition failed is not ok"
    );
    Ok(())
}

#[test]
fn the_three_refusals_the_item_names() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, _bus) = adapter("app-desktop-refusals")?;

    // 1. An action the target does not declare is refused by name, before the
    //    adapter is asked. The registry is the one that checks the declaration.
    let (_other, apps) = apps("app-desktop-refusals-registry")?;
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/ok")));
    let undeclared = apps
        .act(
            &Open,
            &AppAct {
                target: String::from("fixture"),
                action: String::from("detonate"),
                args: args.clone(),
            },
        )
        .err()
        .ok_or("an undeclared action was allowed")?;
    match undeclared {
        AppError::UndeclaredAction { declared, .. } => {
            assert!(declared.contains(&String::from("click")), "{declared:?}");
        }
        other => panic!("unexpected: {other:?}"),
    }

    // 3. A password field is redacted by role before the answer leaves the
    //    adapter, and the redaction is on the node so no caller can forget it.
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    let root = tree.nodes.first().ok_or("the recording has a root")?;
    let secret = root
        .children
        .iter()
        .find(|node| node.node == "/secret")
        .ok_or("the recording has a password field")?;
    assert!(secret.redacted, "the role made it a secret");
    assert_eq!(secret.name, replen_base::replen_proto::REDACTED);
    assert_eq!(secret.display_name(), replen_base::replen_proto::REDACTED);
    assert!(
        !serde_json::to_string(&tree)?.contains("hunter2"),
        "the value is not in the serialised tree"
    );
    Ok(())
}

#[test]
fn a_target_that_publishes_no_tree_says_so() -> Result<(), Box<dyn std::error::Error>> {
    // The adapter, driven: `canvas` is a recorded window whose `tree()` answers
    // `NoTree`, which is what a custom-drawn viewport does. The answer must be
    // `absent` with that reason and `level: pixels` - an empty tree would read
    // as a screen with nothing on it, and only the absent one tells the caller
    // to fall back to pixels. Mutating `read_tree` to return an empty tree
    // reddens this test and nothing else.
    let (_workspace, adapter, _bus) = adapter("app-desktop-absent")?;
    let tree = adapter
        .inspect(&AppInspect {
            target: String::from("canvas"),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert!(!tree.has_tree(), "the target published no tree");
    assert_eq!(
        tree.level,
        Coupling::Pixels,
        "the answer is not a tree read"
    );
    assert_eq!(tree.nodes.len(), 0, "an absent tree has no nodes");
    assert_eq!(
        tree.absent.as_deref(),
        Some("the target publishes no tree: it is a custom-drawn viewport"),
        "the reason is the bus's, not a placeholder"
    );
    // The `ui_tree` observation reports the same fact rather than an empty
    // document: a caller that asked for the tree learns it is not there.
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("canvas"),
            what: Observation::UiTree,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(observed.level, Coupling::Pixels);
    let value = observed.value.ok_or("the observation carries the tree")?;
    assert_eq!(value["absent"], tree.absent.unwrap_or_default());
    Ok(())
}

#[test]
fn a_filter_cannot_probe_a_password_value() -> Result<(), Box<dyn std::error::Error>> {
    // The oracle one layer out. `filter` is caller input, and the recorded tree
    // holds a password field named `hunter2`. A filter compared against the raw
    // name would answer "yes, that secret is on screen" - so the filter is
    // compared against the name after redaction, and this test is the one that
    // reds when that ordering is broken.
    let (_workspace, adapter, _bus) = adapter("app-desktop-filter-secret")?;

    let probed = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            filter: Some(String::from("hunter2")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        probed.nodes.len(),
        0,
        "a filter naming a password value found a node: {}",
        serde_json::to_string(&probed)?
    );

    // And the filter is not simply dead: a real field's name still finds it, so
    // the refusal above is the redaction rather than a filter that matches
    // nothing at all.
    let found = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            filter: Some(String::from("Amount")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(found.nodes.len(), 1, "the text entry is named `Amount`");
    assert_eq!(found.nodes[0].node, "/entry");

    // A role is still matchable, which is the filter's useful half.
    let by_role = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            filter: Some(String::from("push button")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(by_role.nodes.len(), 1);
    assert_eq!(by_role.nodes[0].node, "/ok");

    // The placeholder is the only word a filter can match on a secret field.
    let by_placeholder = adapter
        .inspect(&AppInspect {
            target: String::from("fixture"),
            filter: Some(String::from(replen_base::replen_proto::REDACTED)),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        by_placeholder.nodes.len(),
        1,
        "the field is there, under the placeholder"
    );
    assert_eq!(by_placeholder.nodes[0].node, "/secret");
    assert_eq!(
        by_placeholder.nodes[0].name,
        replen_base::replen_proto::REDACTED
    );
    Ok(())
}

#[test]
fn a_fallback_to_coordinates_is_reported() -> Result<(), Box<dyn std::error::Error>> {
    // The item's rule is "element action first, coordinates as the fallback, and
    // the result records which was used". Both arms of that choice are here,
    // because forcing either to `ActVia::Element` has to red something.
    //
    // The `pointer` window's `/ok` button declares no actions, so an element
    // action on it cannot be delivered and the recorded point is used instead.
    let workspace = replen_base::replen_testkit::TempDir::new("app-desktop-coordinates")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("sessions")
            .join("app")
            .join("out"),
    )?;
    let bus = Arc::new(CassetteBus::read(&fixture("coordinates.cassette.json"))?);
    let adapter = DesktopAdapter::new(
        Arc::clone(&bus) as Arc<dyn replen_base::replen_app::desktop::Bus>,
        store,
    );

    // Arm one: an element that carries no such action, and a caller that names a
    // point. The action lands at the point and the answer says so.
    let mut args = BTreeMap::new();
    args.insert(String::from("path"), Value::String(String::from("/ok")));
    args.insert(String::from("x"), Value::from(10));
    args.insert(String::from("y"), Value::from(20));
    let acted = adapter
        .act(&AppAct {
            target: String::from("pointer"),
            action: String::from("click"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        acted.via,
        ActVia::Coordinates,
        "the element carried no `click`, so the point was used"
    );
    assert_eq!(acted.post.check, "state");
    assert!(
        acted
            .post
            .observed
            .split_whitespace()
            .any(|s| s == "pressed"),
        "the point pressed the button: {:?}",
        acted.post
    );
    assert!(acted.ok);

    // Arm two: a bare point, with no element named at all. The action changed
    // the tree, so the postcondition is the digest and it held.
    let mut args = BTreeMap::new();
    args.insert(String::from("x"), Value::from(30));
    args.insert(String::from("y"), Value::from(40));
    let acted = adapter
        .act(&AppAct {
            target: String::from("pointer"),
            action: String::from("point"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(acted.via, ActVia::Coordinates);
    assert_eq!(acted.post.check, "digest");
    assert_eq!(acted.post.observed, "changed");
    assert!(acted.ok, "the point changed the tree: {:?}", acted.post);

    bus.finish()?;
    Ok(())
}

#[test]
fn a_click_with_no_element_and_no_point_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, _bus) = adapter("app-desktop-no-args")?;
    let error = adapter
        .act(&AppAct {
            target: String::from("fixture"),
            action: String::from("click"),
            args: BTreeMap::new(),
        })
        .err()
        .ok_or("an action with no element and no point was accepted")?;
    assert!(
        matches!(error, AppError::InvalidArgument { field: "args", .. }),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn a_real_time_window_refuses_step_and_a_snapshot_is_an_artifact()
-> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, _bus) = adapter("app-desktop-step")?;
    let refused = adapter
        .step(&AppStep {
            target: String::from("fixture"),
            ticks: 1,
        })
        .err()
        .ok_or("a real-time window was stepped")?;
    assert!(
        matches!(refused, AppError::NotSteppable { .. }),
        "unexpected: {refused:?}"
    );

    let taken = adapter
        .snapshot(&AppSnapshot {
            target: String::from("fixture"),
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(taken.artifact.kind, "snapshot");
    assert_eq!(taken.artifact.media, "application/json");
    assert!(taken.artifact.bytes > 0);
    Ok(())
}

#[test]
fn the_only_wait_is_a_predicate_with_a_deadline() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, apps) = apps("app-desktop-wait")?;
    let waited = apps
        .wait_for(
            &Open,
            &replen_base::replen_proto::app::AppWaitFor {
                target: String::from("fixture"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("Amount"),
                },
                deadline_ms: 200,
            },
        )
        .map_err(|error| error.to_string())?;
    assert!(waited.satisfied, "the recording holds the predicate");
    assert_eq!(waited.level, Coupling::Tree);

    // A wait with no bound is a sleep wearing a predicate, and it is refused
    // before the adapter is asked.
    let refused = apps
        .wait_for(
            &Open,
            &replen_base::replen_proto::app::AppWaitFor {
                target: String::from("fixture"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("Amount"),
                },
                deadline_ms: 0,
            },
        )
        .err()
        .ok_or("a wait with no deadline was accepted")?;
    assert!(matches!(
        refused,
        AppError::InvalidArgument {
            field: "deadline_ms",
            ..
        }
    ));
    Ok(())
}

#[test]
fn a_clock_that_moves_past_the_deadline_makes_the_wait_a_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    // The overrun refusal is the registry's, not the adapter's: an adapter that
    // overran its deadline is a refusal naming both numbers rather than an answer
    // that quietly took longer than the caller allowed.
    struct Frozen(Arc<AtomicU64>);
    impl Clock for Frozen {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }
    struct Slow(Arc<AtomicU64>);
    impl replen_base::replen_app::adapter::Adapter for Slow {
        fn hello(&self) -> replen_base::replen_proto::app::AppHello {
            replen_base::replen_proto::app::AppHello {
                name: String::from("slow"),
                version: String::from("0.1.0"),
                kind: String::from("fixture"),
                capabilities: vec![String::from("wait_for")],
                step_mode: StepMode::Pause,
                profile: None,
            }
        }
        fn targets(&self) -> Result<Vec<replen_base::replen_proto::app::AppTarget>, AppError> {
            Ok(vec![replen_base::replen_proto::app::AppTarget {
                target: String::from("slow"),
                kind: String::from("fixture"),
                step_mode: StepMode::Pause,
                capabilities: vec![String::from("wait_for")],
            }])
        }
        fn describe(
            &self,
            target: &str,
        ) -> Result<replen_base::replen_proto::app::AppDescribed, AppError> {
            Ok(replen_base::replen_proto::app::AppDescribed {
                target: target.to_owned(),
                hello: self.hello(),
                actions: vec![String::from("press")],
                observations: Vec::new(),
                permissions: vec![String::from(replen_base::replen_app::CONTROL_ACTION)],
            })
        }
        fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
            Ok(AppTree::absent(&params.target, "no tree"))
        }
        fn act(
            &self,
            params: &AppAct,
        ) -> Result<replen_base::replen_proto::app::AppActed, AppError> {
            Err(AppError::failed(&params.target, "no action"))
        }
        fn observe(
            &self,
            params: &AppObserve,
        ) -> Result<replen_base::replen_proto::app::AppObserved, AppError> {
            Err(AppError::failed(&params.target, "no observation"))
        }
        fn step(
            &self,
            params: &AppStep,
        ) -> Result<replen_base::replen_proto::app::AppStepped, AppError> {
            Err(AppError::failed(&params.target, "no step"))
        }
        fn snapshot(
            &self,
            params: &AppSnapshot,
        ) -> Result<replen_base::replen_proto::app::AppSnapshotTaken, AppError> {
            Err(AppError::failed(&params.target, "no snapshot"))
        }
        fn wait_for(
            &self,
            params: &replen_base::replen_proto::app::AppWaitFor,
        ) -> Result<replen_base::replen_proto::app::AppWaited, AppError> {
            self.0.fetch_add(400, Ordering::Relaxed);
            Ok(replen_base::replen_proto::app::AppWaited {
                target: params.target.clone(),
                satisfied: false,
                waited_ms: 400,
                level: Coupling::Tree,
            })
        }
    }

    let now = Arc::new(AtomicU64::new(1_000));
    let mut apps = Apps::new().with_clock(Arc::new(Frozen(Arc::clone(&now))));
    apps.register(Arc::new(Slow(now)));
    let refused = apps
        .wait_for(
            &Open,
            &replen_base::replen_proto::app::AppWaitFor {
                target: String::from("slow"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("never"),
                },
                deadline_ms: 250,
            },
        )
        .err()
        .ok_or("an overrun was accepted")?;
    match refused {
        AppError::Failed { reason, .. } => {
            assert!(reason.contains("400") && reason.contains("250"), "{reason}");
        }
        other => panic!("unexpected: {other:?}"),
    }
    Ok(())
}
