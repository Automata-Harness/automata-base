//! The browser adapter's whole flow, replayed from a cassette with no browser.
//!
//! The offline gate has no browser, no display and no network, so this file is
//! what makes the adapter's behaviour a claim rather than a design: the same
//! adapter, the same registry and the same protocol, with the `BiDi` session
//! replaced by `tests/fixtures/browser.cassette.json`. Connect, inspect, act,
//! postcondition, the desktop fallback, the three observations, the bounds,
//! the network refusal and the download refusal.
//!
//! The cassette is a recording a human reads in a diff, and
//! [`CassetteSession::finish`] fails when a recorded action was never asked for:
//! a stale line is a red test rather than a recording that no longer records
//! anything. The committed fixture holds no password value - a password node is
//! recorded by role and placeholder - and a test reads its bytes to prove it.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use replen_base::replen_app::adapter::{Adapter, AppError};
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::browser::cassette::{
    BrowserCassette, CASSETTE_VERSION, CassetteSession, Effect, RecordedAction, RecordedPage,
};
use replen_base::replen_app::browser::policy::NetworkPolicy;
use replen_base::replen_app::browser::profile::Profile;
use replen_base::replen_app::browser::session::{
    BrowserError, BrowserInfo, BrowserSession, CdpExtras, ConsoleEntry, Navigation, NetworkEntry,
    PageNode, Reach, SessionAction,
};
use replen_base::replen_app::browser::{
    BrowserAdapter, Fallback, MAX_CONSOLE, MAX_DOM_BYTES, MAX_NETWORK, MAX_NODES, MAX_TEXT_BYTES,
};
use replen_base::replen_app::cassette::CassetteBus;
use replen_base::replen_app::desktop::{Bus, DesktopAdapter};
use replen_base::replen_proto::Value;
use replen_base::replen_proto::app::{
    AppAct, AppInspect, AppObserve, AppSnapshot, AppStep, AppWaitFor, Coupling, Observation,
    Predicate, PredicateOn, REDACTED, StepMode,
};

/// One fixture file, by name.
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-app"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// The committed browser cassette.
fn cassette() -> Result<BrowserCassette, Box<dyn std::error::Error>> {
    Ok(BrowserCassette::read(&fixture("browser.cassette.json"))?)
}

/// One browser flow's fixture: the workspace, the adapter, the recorded session
/// and the desktop window's bus when a fallback is attached.
type Harness = (
    replen_base::replen_testkit::TempDir,
    BrowserAdapter,
    Arc<CassetteSession>,
    Option<Arc<CassetteBus>>,
);

/// Whether the harness also attaches the recorded CDP extras.
#[derive(Clone, Copy)]
enum ExtrasMode {
    /// Attach the recorded CDP extras.
    Attached,
    /// Attach no extras.
    Detached,
}

/// Whether the harness also attaches the recorded desktop fallback.
#[derive(Clone, Copy)]
enum WindowFallback {
    /// Attach the recorded desktop fallback.
    Attached,
    /// Attach no desktop fallback.
    Detached,
}

/// The adapter over the committed cassette, its session, and the window bus when
/// a desktop fallback is attached.
fn harness(
    label: &str,
    extras: ExtrasMode,
    fallback: WindowFallback,
) -> Result<Harness, Box<dyn std::error::Error>> {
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
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-flow")?;
    let session = Arc::new(CassetteSession::new(cassette()?)?);
    let extras_arc: Option<Arc<dyn CdpExtras>> = if matches!(extras, ExtrasMode::Attached) {
        Some(Arc::clone(&session) as Arc<dyn CdpExtras>)
    } else {
        None
    };
    let policy = NetworkPolicy::new(["127.0.0.1:8080"])?;
    let mut adapter = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        extras_arc,
        store,
        profile,
        policy,
    )?;
    let window_bus = if matches!(fallback, WindowFallback::Attached) {
        let bus = Arc::new(CassetteBus::read(&fixture("browser-window.cassette.json"))?);
        let desktop_store = ArtifactStore::new(
            workspace.path(),
            workspace
                .path()
                .join(WORKSPACE_MARKER)
                .join("sessions")
                .join("desktop"),
        )?;
        let desktop = DesktopAdapter::new(Arc::clone(&bus) as Arc<dyn Bus>, desktop_store);
        adapter = adapter.with_fallback(Fallback::new(Arc::new(desktop), "chromium-window"));
        Some(bus)
    } else {
        None
    };
    Ok((workspace, adapter, session, window_bus))
}

/// An adapter over a synthetic cassette, with no extras and no fallback.
fn synthetic(
    label: &str,
    cassette: BrowserCassette,
) -> Result<
    (
        replen_base::replen_testkit::TempDir,
        BrowserAdapter,
        Arc<CassetteSession>,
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
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-synthetic")?;
    let session = Arc::new(CassetteSession::new(cassette)?);
    let policy = NetworkPolicy::new(["127.0.0.1:8080"])?;
    let adapter = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        None,
        store,
        profile,
        policy,
    )?;
    Ok((workspace, adapter, session))
}

/// A cassette with one page and no recorded action.
fn page_cassette(tree: PageNode, dom: String) -> BrowserCassette {
    BrowserCassette {
        version: CASSETTE_VERSION,
        browser: BrowserInfo {
            target: String::from("browser"),
            name: String::from("chromium"),
            version: String::from("141"),
            webdriver: String::from("bidi"),
        },
        page: RecordedPage {
            url: String::from("http://127.0.0.1:8080/"),
            dom,
            tree,
        },
        downloads: Vec::new(),
        actions: Vec::new(),
        console: Vec::new(),
        network: Vec::new(),
        screenshot: String::from("89504e47"),
    }
}

/// The number of nodes in a bounded answer.
fn count(nodes: &[replen_base::replen_proto::app::AppNode]) -> usize {
    nodes.iter().map(|node| 1 + count(&node.children)).sum()
}

/// The full inspect params for one target.
fn inspect() -> AppInspect {
    AppInspect {
        target: String::from("browser"),
        ..AppInspect::default()
    }
}

#[test]
fn the_committed_fixture_is_readable_names_its_version_and_holds_no_password()
-> Result<(), Box<dyn std::error::Error>> {
    let cassette = cassette()?;
    assert_eq!(cassette.version, CASSETTE_VERSION);
    assert_eq!(cassette.browser.name, "chromium");
    assert_eq!(cassette.page.tree.reference, "r1");
    let bytes = std::fs::read_to_string(fixture("browser.cassette.json"))?;
    assert!(!bytes.contains("hunter2"), "the fixture carries a password");
    assert!(
        bytes.contains("<redacted>"),
        "the password node is recorded"
    );
    Ok(())
}

#[test]
fn connect_inspect_act_postcondition_and_artifacts() -> Result<(), Box<dyn std::error::Error>> {
    let (workspace, adapter, session, window_bus) = harness(
        "browser-flow",
        ExtrasMode::Attached,
        WindowFallback::Attached,
    )?;
    assert_connect(&adapter)?;
    assert_inspect(&adapter)?;
    assert_actions(&adapter)?;
    let bus = window_bus.as_ref().ok_or("the window bus")?;
    bus.finish()?;
    assert_artifacts(&adapter, &workspace)?;
    assert_values(&adapter)?;
    assert_refusals(&adapter)?;
    session.finish()?;
    Ok(())
}

/// Connect: the adapter says what it is and what it can do.
fn assert_connect(adapter: &BrowserAdapter) -> Result<(), Box<dyn std::error::Error>> {
    // Connect: the adapter says what it is, where its profile is, and how its
    // target advances.
    let hello = adapter.hello();
    assert_eq!(hello.kind, "browser");
    assert_eq!(hello.step_mode, StepMode::Realtime);
    assert_eq!(hello.name, "bidi-chromium");
    let profile = hello.profile.as_deref().ok_or("hello names the profile")?;
    assert_eq!(profile, adapter.profile().id());
    assert!(!profile.contains('/'), "the profile id is not a path");
    assert!(
        !hello.capabilities.iter().any(|word| word == "step"),
        "a browser is not steppable: {:?}",
        hello.capabilities
    );

    let targets = adapter.targets().map_err(|error| error.to_string())?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].target, "browser");
    assert_eq!(targets[0].kind, "browser");
    assert_eq!(targets[0].step_mode, StepMode::Realtime);

    let described = adapter
        .describe("browser")
        .map_err(|error| error.to_string())?;
    assert_eq!(described.actions, ["click", "navigate", "press", "type"]);
    assert_eq!(
        described.observations,
        ["console", "dom", "network", "screenshot", "ui_tree"]
    );
    assert_eq!(
        described.permissions,
        ["app.control", "browser.net"],
        "driving the page and reaching the network are two classes"
    );
    Ok(())
}

/// Inspect: the page tree is primary, and a canvas names its fallback.
fn assert_inspect(adapter: &BrowserAdapter) -> Result<(), Box<dyn std::error::Error>> {
    // Inspect: the page's own tree, with references the act will use.
    let tree = adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert_eq!(tree.level, Coupling::Tree);
    assert!(tree.has_tree());
    assert!(tree.fallback.is_none(), "the page tree answered itself");
    let root = tree.nodes.first().ok_or("the page has a root")?;
    assert_eq!(root.node, "r1");
    assert_eq!(root.role, "RootWebArea");
    let button = root
        .children
        .iter()
        .find(|node| node.node == "r5")
        .ok_or("the page has a submit button")?;
    assert_eq!(button.name, "Submit");
    let canvas = root
        .children
        .iter()
        .find(|node| node.node == "r6")
        .ok_or("the page has a canvas")?;
    assert_eq!(canvas.role, "canvas");
    assert!(
        !tree.truncated,
        "the recorded page is under the bounds: {} nodes",
        count(&tree.nodes)
    );
    // The page tree is primary: a whole inspect still answers the page, not the
    // desktop window, even when a fallback is attached.
    let whole = adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert!(whole.fallback.is_none(), "a whole page read is the page's");

    // A canvas is unreachable from the page tree, so a read of it falls back to
    // the desktop adapter on the browser window and says so.
    let fallen = adapter
        .inspect(&AppInspect {
            target: String::from("browser"),
            path: Some(String::from("r6")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(fallen.fallback.as_deref(), Some("chromium-window"));
    assert_eq!(fallen.target, "browser", "the answer is for this target");
    let window = fallen.nodes.first().ok_or("the window has a tree")?;
    assert_eq!(window.role, "frame", "the desktop adapter answered");
    assert_eq!(window.node, "/");
    Ok(())
}

/// Act by name, by reference, by key, by URL and by coordinates.
fn assert_actions(adapter: &BrowserAdapter) -> Result<(), Box<dyn std::error::Error>> {
    // Act by role and name: the reference is looked up in the page tree, and
    // the postcondition is the value the page holds afterwards.
    let mut args = BTreeMap::new();
    args.insert(
        String::from("role"),
        Value::String(String::from("text entry")),
    );
    args.insert(String::from("name"), Value::String(String::from("Name")));
    args.insert(String::from("text"), Value::String(String::from("ada")));
    let typed = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("type"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(typed.via, replen_base::replen_proto::app::ActVia::Element);
    assert_eq!(typed.post.check, "value");
    assert_eq!(typed.post.expect, "ada");
    assert_eq!(typed.post.observed, "ada");
    assert!(typed.ok, "the postcondition held: {:?}", typed.post);

    // Act by reference: a click whose postcondition is the page's digest.
    let mut args = BTreeMap::new();
    args.insert(String::from("node"), Value::String(String::from("r5")));
    let clicked = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("click"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(clicked.post.check, "digest");
    assert!(clicked.ok, "the click changed the page: {:?}", clicked.post);

    // A press: the key reaches the page, and the digest says it changed.
    let mut args = BTreeMap::new();
    args.insert(String::from("key"), Value::String(String::from("Enter")));
    let pressed = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("press"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert!(pressed.ok, "the press changed the page: {:?}", pressed.post);

    // A navigate: the URL postcondition, not an acknowledgement.
    let mut args = BTreeMap::new();
    args.insert(
        String::from("url"),
        Value::String(String::from("http://127.0.0.1:8080/form")),
    );
    let navigated = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("navigate"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(navigated.post.check, "url");
    assert!(navigated.ok, "{:?}", navigated.post);
    // An action on the canvas goes through the desktop's coordinate route, and
    // the answer says which route it used.
    let mut args = BTreeMap::new();
    args.insert(String::from("node"), Value::String(String::from("r6")));
    args.insert(String::from("x"), Value::from(30));
    args.insert(String::from("y"), Value::from(40));
    let point = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("click"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(
        point.via,
        replen_base::replen_proto::app::ActVia::Coordinates
    );
    assert!(
        point.ok,
        "the desktop fallback met its check: {:?}",
        point.post
    );
    Ok(())
}

/// The screenshot, DOM and snapshot are files, never turn content.
fn assert_artifacts(
    adapter: &BrowserAdapter,
    workspace: &replen_base::replen_testkit::TempDir,
) -> Result<(), Box<dyn std::error::Error>> {
    // The screenshot is an artifact: a path, a digest and a length.
    let shot = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Screenshot,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(shot.level, Coupling::Pixels);
    let artifact = shot.artifact.ok_or("a screenshot is an artifact")?;
    assert_eq!(artifact.kind, "screenshot");
    assert_eq!(artifact.bytes, 8);
    assert_eq!(
        artifact.digest,
        blake3::hash(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
            .to_hex()
            .to_string()
    );
    let on_disk = workspace.path().join(&artifact.path);
    assert_eq!(std::fs::read(on_disk)?.len(), 8);

    // The DOM is a file with a named cut, never HTML in the turn.
    let dom = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Dom,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(dom.level, Coupling::Tree);
    let artifact = dom.artifact.as_ref().ok_or("a DOM is an artifact")?;
    assert_eq!(artifact.kind, "dom");
    assert_eq!(artifact.media, "text/html");
    let value = dom
        .value
        .as_ref()
        .ok_or("the DOM observation names its cut")?;
    assert!(
        value.get("cut").and_then(Value::as_u64).is_some(),
        "{value}"
    );
    assert!(
        !serde_json::to_string(&dom)?.contains("<html"),
        "the DOM reached the turn"
    );
    let document = std::fs::read_to_string(workspace.path().join(&artifact.path))?;
    assert!(document.starts_with("<html"), "the artifact holds the DOM");
    // A snapshot is a replayable record of the page's state.
    let snapshot = adapter
        .snapshot(&AppSnapshot {
            target: String::from("browser"),
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(snapshot.artifact.kind, "snapshot");
    let taken = std::fs::read_to_string(workspace.path().join(&snapshot.artifact.path))?;
    assert!(taken.contains("http://127.0.0.1:8080/form"), "{taken}");
    Ok(())
}

/// The tree, console and network values, and the three waits.
fn assert_values(adapter: &BrowserAdapter) -> Result<(), Box<dyn std::error::Error>> {
    // The page tree as a value, and the two Chromium extras.
    let tree_value = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::UiTree,
        })
        .map_err(|error| error.to_string())?;
    assert!(tree_value.value.is_some());
    let console = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Console,
        })
        .map_err(|error| error.to_string())?;
    let entries = console.value.ok_or("the console is a value")?;
    assert_eq!(entries.as_array().map(Vec::len), Some(2));
    let network = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Network,
        })
        .map_err(|error| error.to_string())?;
    let entries = network.value.ok_or("the network is a value")?;
    assert_eq!(entries.as_array().map(Vec::len), Some(2));
    assert!(
        !serde_json::to_string(&entries)?.contains("header"),
        "a network observation carries no header"
    );

    // A wait is one event-loop evaluation, and it never holds on a secret.
    let waited = adapter
        .wait_for(&AppWaitFor {
            target: String::from("browser"),
            predicate: Predicate {
                on: PredicateOn::Tree,
                expect: String::from("Submit"),
            },
            deadline_ms: 100,
        })
        .map_err(|error| error.to_string())?;
    assert!(waited.satisfied);
    let absent = adapter
        .wait_for(&AppWaitFor {
            target: String::from("browser"),
            predicate: Predicate {
                on: PredicateOn::Tree,
                expect: String::from("no-such-node"),
            },
            deadline_ms: 100,
        })
        .map_err(|error| error.to_string())?;
    assert!(!absent.satisfied);
    let dom_wait = adapter
        .wait_for(&AppWaitFor {
            target: String::from("browser"),
            predicate: Predicate {
                on: PredicateOn::Dom,
                expect: String::from("Sign in"),
            },
            deadline_ms: 100,
        })
        .map_err(|error| error.to_string())?;
    assert!(dom_wait.satisfied);
    Ok(())
}

/// Step and redirect refusals are named, not swallowed.
fn assert_refusals(adapter: &BrowserAdapter) -> Result<(), Box<dyn std::error::Error>> {
    // A browser runs in real time: step refuses and names the mode.
    let stepped = adapter.step(&AppStep {
        target: String::from("browser"),
        ticks: 1,
    });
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
    // A redirect to a host outside the allowlist is refused after the session
    // has already left the granted host: the final URL is checked, not only the
    // requested one.
    let mut args = BTreeMap::new();
    args.insert(
        String::from("url"),
        Value::String(String::from("http://127.0.0.1:8080/redirect")),
    );
    let redirected = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("navigate"),
        args,
    });
    match redirected {
        Err(AppError::Denied { action, reason, .. }) => {
            assert_eq!(action, "browser.net");
            assert!(reason.contains("redirected"), "{reason}");
            assert!(reason.contains("evil.test"), "{reason}");
        }
        other => panic!("a redirect escaped the allowlist: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_url_outside_the_allowlist_is_refused_by_name() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, session, _bus) = harness(
        "browser-net-refusal",
        ExtrasMode::Attached,
        WindowFallback::Detached,
    )?;
    let mut args = BTreeMap::new();
    args.insert(
        String::from("url"),
        Value::String(String::from("https://evil.test/")),
    );
    let refused = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("navigate"),
        args,
    });
    match refused {
        Err(AppError::Denied { action, reason, .. }) => {
            assert_eq!(action, "browser.net");
            assert!(reason.contains("evil.test"), "{reason}");
            assert!(reason.contains("no browser.net rule"), "{reason}");
        }
        other => panic!("an unlisted URL was followed: {other:?}"),
    }
    // The refusal happened before the session was asked, so the recording's
    // navigations are still unconsumed.
    assert!(session.finish().is_err());
    Ok(())
}

#[test]
fn a_download_is_refused_by_name_and_never_written() -> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, _session, _bus) = harness(
        "browser-download",
        ExtrasMode::Attached,
        WindowFallback::Detached,
    )?;
    let mut args = BTreeMap::new();
    args.insert(
        String::from("url"),
        Value::String(String::from("http://127.0.0.1:8080/download")),
    );
    let refused = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("navigate"),
        args,
    });
    match refused {
        Err(AppError::Denied { action, reason, .. }) => {
            assert_eq!(action, "browser.download");
            assert!(reason.contains("blocked"), "{reason}");
            assert!(reason.contains("/download"), "{reason}");
        }
        other => panic!("a download was followed: {other:?}"),
    }
    Ok(())
}

#[test]
fn the_page_tree_is_primary_and_a_canvas_names_the_desktop_fallback()
-> Result<(), Box<dyn std::error::Error>> {
    let (_workspace, adapter, _session, _bus) = harness(
        "browser-no-fallback",
        ExtrasMode::Detached,
        WindowFallback::Detached,
    )?;
    let whole = adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert!(whole.has_tree());
    assert!(whole.fallback.is_none());
    let canvas = adapter
        .inspect(&AppInspect {
            target: String::from("browser"),
            path: Some(String::from("r6")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert!(!canvas.has_tree(), "a canvas is not an empty page");
    let reason = canvas.absent.as_deref().ok_or("the canvas names why")?;
    assert!(reason.contains("canvas"), "{reason}");
    assert!(reason.contains("desktop fallback"), "{reason}");
    Ok(())
}

#[test]
fn a_page_filter_cannot_probe_a_password_value() -> Result<(), Box<dyn std::error::Error>> {
    let tree = PageNode {
        reference: String::from("r1"),
        role: String::from("RootWebArea"),
        name: String::from("Form"),
        children: vec![PageNode {
            reference: String::from("r2"),
            role: String::from("password text"),
            name: String::from("hunter2"),
            value: Some(String::from("hunter2")),
            ..PageNode::default()
        }],
        ..PageNode::default()
    };
    let (_workspace, adapter, _session) = synthetic(
        "browser-filter",
        page_cassette(tree, String::from("<html></html>")),
    )?;
    let probed = adapter
        .inspect(&AppInspect {
            target: String::from("browser"),
            filter: Some(String::from("hunter2")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(probed.nodes.len(), 0, "the filter read a password value");
    let found = adapter
        .inspect(&AppInspect {
            target: String::from("browser"),
            filter: Some(String::from("<redacted>")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(found.nodes.len(), 1);
    assert_eq!(found.nodes[0].node, "r2");
    assert!(found.nodes[0].redacted);
    let serialised = serde_json::to_string(&found)?;
    assert!(!serialised.contains("hunter2"), "{serialised}");
    Ok(())
}

#[test]
fn a_tree_is_bounded_per_call_and_says_when_it_was_cut() -> Result<(), Box<dyn std::error::Error>> {
    let wide = PageNode {
        reference: String::from("r1"),
        role: String::from("RootWebArea"),
        name: String::from("Wide"),
        children: (0..450)
            .map(|index| PageNode::leaf(format!("c{index}"), "paragraph", format!("p{index}")))
            .collect(),
        ..PageNode::default()
    };
    let (_workspace, adapter, _session) = synthetic(
        "browser-wide",
        page_cassette(wide, String::from("<html></html>")),
    )?;
    let tree = adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert!(tree.truncated, "450 children are over the node bound");
    assert!(
        count(&tree.nodes) <= MAX_NODES,
        "{} nodes",
        count(&tree.nodes)
    );

    let mut deep = PageNode::leaf("leaf", "paragraph", "leaf");
    for index in (0..20).rev() {
        deep = PageNode {
            reference: format!("d{index}"),
            role: String::from("generic"),
            name: String::new(),
            children: vec![deep],
            ..PageNode::default()
        };
    }
    let (_workspace, deep_adapter, _session) = synthetic(
        "browser-deep",
        page_cassette(deep, String::from("<html></html>")),
    )?;
    let tree = deep_adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert!(tree.truncated, "a 20-deep tree is over the depth bound");
    Ok(())
}

#[test]
fn a_dom_dump_is_cut_and_bounded_and_never_reaches_the_turn()
-> Result<(), Box<dyn std::error::Error>> {
    let dom = format!("<html>{}</html>", "x".repeat(MAX_DOM_BYTES + 1000));
    let tree = PageNode::leaf("r1", "RootWebArea", "Page");
    let (workspace, adapter, _session) = synthetic("browser-dom-cut", page_cassette(tree, dom))?;
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Dom,
        })
        .map_err(|error| error.to_string())?;
    let artifact = observed.artifact.as_ref().ok_or("a DOM is an artifact")?;
    assert_eq!(artifact.bytes, u64::try_from(MAX_DOM_BYTES).unwrap_or(0));
    let value = observed.value.as_ref().ok_or("the cut is named")?;
    assert_eq!(
        value.get("cut").and_then(Value::as_u64),
        Some(u64::try_from(MAX_DOM_BYTES).unwrap_or(0))
    );
    assert_eq!(value.get("truncated").and_then(Value::as_bool), Some(true));
    let serialised = serde_json::to_string(&observed)?;
    assert!(!serialised.contains("<html"), "the DOM reached the turn");
    assert!(
        !serialised.contains(&"x".repeat(100)),
        "the DOM body reached the turn"
    );
    let on_disk = std::fs::read(workspace.path().join(&artifact.path))?;
    assert_eq!(on_disk.len(), MAX_DOM_BYTES);
    Ok(())
}

#[test]
fn console_and_network_are_chromium_extras_that_are_declared_and_bounded()
-> Result<(), Box<dyn std::error::Error>> {
    // Without the extras, the observations are refused by name and `describe`
    // does not advertise them.
    let (_workspace, base, _session, _bus) = harness(
        "browser-no-extras",
        ExtrasMode::Detached,
        WindowFallback::Detached,
    )?;
    let described = base
        .describe("browser")
        .map_err(|error| error.to_string())?;
    assert_eq!(described.observations, ["dom", "screenshot", "ui_tree"]);
    let refused = base.observe(&AppObserve {
        target: String::from("browser"),
        what: Observation::Console,
    });
    assert!(
        matches!(refused, Err(AppError::Unsupported { .. })),
        "unexpected: {refused:?}"
    );

    // With them, a long console line is cut and only the last MAX_CONSOLE
    // entries are kept.
    let mut cassette = page_cassette(
        PageNode::leaf("r1", "RootWebArea", "Page"),
        String::from("<html></html>"),
    );
    for index in 0..(MAX_CONSOLE + 10) {
        cassette
            .console
            .push(replen_base::replen_app::browser::session::ConsoleEntry {
                level: String::from("info"),
                text: format!("line {index} {}", "x".repeat(MAX_TEXT_BYTES + 100)),
            });
    }
    for index in 0..(MAX_NETWORK + 10) {
        cassette
            .network
            .push(replen_base::replen_app::browser::session::NetworkEntry {
                method: String::from("GET"),
                url: format!("http://127.0.0.1:8080/{index}"),
                status: 200,
                resource: String::from("Document"),
                mime: String::from("text/html"),
            });
    }
    let workspace = replen_base::replen_testkit::TempDir::new("browser-extras")?;
    let store = ArtifactStore::new(
        workspace.path(),
        workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("sessions")
            .join("app")
            .join("out"),
    )?;
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-extras")?;
    let session = Arc::new(CassetteSession::new(cassette)?);
    let extras: Arc<dyn CdpExtras> = Arc::clone(&session) as Arc<dyn CdpExtras>;
    let adapter = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        Some(extras),
        store,
        profile,
        NetworkPolicy::new(["127.0.0.1:8080"])?,
    )?;
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Console,
        })
        .map_err(|error| error.to_string())?;
    let entries = observed.value.ok_or("the console is a value")?;
    let entries = entries.as_array().ok_or("the console is an array")?;
    assert_eq!(entries.len(), MAX_CONSOLE);
    let text = entries[0]
        .get("text")
        .and_then(Value::as_str)
        .ok_or("a console entry names its text")?;
    assert!(text.len() <= MAX_TEXT_BYTES + 3, "{} bytes", text.len());

    // The network log is bounded by the same rule, so a page that fetches
    // more than the cap cannot grow the turn without limit.
    let observed = adapter
        .observe(&AppObserve {
            target: String::from("browser"),
            what: Observation::Network,
        })
        .map_err(|error| error.to_string())?;
    let entries = observed.value.ok_or("the network log is a value")?;
    let entries = entries.as_array().ok_or("the network log is an array")?;
    assert_eq!(entries.len(), MAX_NETWORK);
    assert_eq!(
        entries[0].get("url").and_then(Value::as_str),
        Some("http://127.0.0.1:8080/10"),
        "the bound keeps the last entries"
    );
    Ok(())
}

#[test]
fn an_action_that_was_delivered_but_not_confirmed_is_ok_false()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: an adapter that answered `ok`
    // from its own optimism. The recording applies `grace` to the field, so a
    // `type` asking for `ada` is delivered - the element carried the action -
    // and its postcondition does not hold. `ok` is `post.satisfied` and nothing
    // else.
    let mut cassette = page_cassette(
        PageNode {
            reference: String::from("r1"),
            role: String::from("RootWebArea"),
            name: String::from("Form"),
            children: vec![PageNode {
                reference: String::from("r2"),
                role: String::from("text entry"),
                name: String::from("Name"),
                value: Some(String::new()),
                ..PageNode::default()
            }],
            ..PageNode::default()
        },
        String::from("<html></html>"),
    );
    cassette.actions.push(RecordedAction {
        action: String::from("type"),
        reference: Some(String::from("r2")),
        text: Some(String::from("ada")),
        key: None,
        url: None,
        effect: Effect::SetValue {
            reference: String::from("r2"),
            text: String::from("grace"),
        },
    });
    let (_workspace, adapter, _session) = synthetic("browser-unconfirmed", cassette)?;
    let mut args = BTreeMap::new();
    args.insert(String::from("node"), Value::String(String::from("r2")));
    args.insert(String::from("text"), Value::String(String::from("ada")));
    let acted = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("type"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert!(!acted.post.satisfied, "the field held grace, not ada");
    assert_eq!(acted.post.expect, "ada");
    assert_eq!(acted.post.observed, "grace");
    assert!(
        !acted.ok,
        "a delivered action whose postcondition failed is not ok"
    );
    Ok(())
}

#[test]
fn a_stale_recording_line_reddens() -> Result<(), Box<dyn std::error::Error>> {
    // A fresh session that drives nothing has not asked for the recording's
    // actions, and `finish` is the drift check that says so.
    let session = Arc::new(CassetteSession::new(cassette()?)?);
    let error = session.finish();
    assert!(
        matches!(
            error,
            Err(replen_base::replen_app::browser::cassette::CassetteError::Unconsumed { .. })
        ),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn the_profile_is_fresh_and_discarded_with_the_session() -> Result<(), Box<dyn std::error::Error>> {
    let (workspace, adapter, _session, _bus) = harness(
        "browser-profile",
        ExtrasMode::Attached,
        WindowFallback::Detached,
    )?;
    let hello = adapter.hello();
    let id = hello.profile.as_deref().ok_or("hello names the profile")?;
    assert_eq!(id, adapter.profile().id());
    let path = adapter.profile().path().to_path_buf();
    assert!(
        path.starts_with(workspace.path()),
        "the profile is the session's"
    );
    assert!(path.exists());
    drop(adapter);
    assert!(
        !path.exists(),
        "the profile outlived the session at {}",
        path.display()
    );
    Ok(())
}

#[test]
fn a_canvas_read_without_a_fallback_absent_and_a_reach_is_a_page_fact()
-> Result<(), Box<dyn std::error::Error>> {
    // A cross-origin frame is the other unreachable reach, and the answer names
    // it rather than returning an empty subtree.
    let (_workspace, adapter, _session, _bus) = harness(
        "browser-iframe",
        ExtrasMode::Detached,
        WindowFallback::Detached,
    )?;
    let frame = adapter
        .inspect(&AppInspect {
            target: String::from("browser"),
            path: Some(String::from("r7")),
            ..AppInspect::default()
        })
        .map_err(|error| error.to_string())?;
    assert!(!frame.has_tree());
    let reason = frame.absent.as_deref().ok_or("the frame names why")?;
    assert!(reason.contains("cross_origin_frame"), "{reason}");
    // The whole-page read still shows the frame as a node, though, because the
    // page's tree is primary.
    let whole = adapter
        .inspect(&inspect())
        .map_err(|error| error.to_string())?;
    assert!(whole.has_tree());
    assert_eq!(
        whole
            .nodes
            .first()
            .and_then(|root| root.children.iter().find(|node| node.node == "r7"))
            .map(|node| node.role.as_str()),
        Some("iframe")
    );
    // The reach is a page fact, not a fabricated empty tree.
    assert!(!Reach::CrossOriginFrame.reachable());
    Ok(())
}

#[test]
fn a_typed_password_postcondition_is_redacted() -> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: `let secret = is_secret_role(..)`
    // flipped to `false` leaves the flow green, because the value it typed and
    // the value it read are the same string. The postcondition would then carry
    // the password in `expect` and `observed`, which is what a model reads.
    let mut cassette = page_cassette(
        PageNode {
            reference: String::from("r1"),
            role: String::from("RootWebArea"),
            name: String::from("Form"),
            children: vec![PageNode {
                reference: String::from("r2"),
                role: String::from("password text"),
                name: String::from("Password"),
                value: Some(String::new()),
                ..PageNode::default()
            }],
            ..PageNode::default()
        },
        String::from("<html><body><input type=\"password\"></body></html>"),
    );
    cassette.actions.push(RecordedAction {
        action: String::from("type"),
        reference: Some(String::from("r2")),
        text: Some(String::from("hunter2")),
        key: None,
        url: None,
        effect: Effect::SetValue {
            reference: String::from("r2"),
            text: String::from("hunter2"),
        },
    });
    let (_workspace, adapter, _session) = synthetic("browser-secret-post", cassette)?;
    let mut args = BTreeMap::new();
    args.insert(String::from("node"), Value::String(String::from("r2")));
    args.insert(String::from("text"), Value::String(String::from("hunter2")));
    let acted = adapter
        .act(&AppAct {
            target: String::from("browser"),
            action: String::from("type"),
            args,
        })
        .map_err(|error| error.to_string())?;
    assert_eq!(acted.post.check, "value");
    assert_eq!(acted.post.expect, REDACTED);
    assert_eq!(acted.post.observed, REDACTED);
    assert!(
        acted.ok,
        "the action was delivered and the field held the text: {:?}",
        acted.post
    );
    let rendered = serde_json::to_string(&acted)?;
    assert!(
        !rendered.contains("hunter2"),
        "the password reached the answer: {rendered}"
    );
    Ok(())
}

#[test]
fn a_wait_on_a_value_or_a_digest_is_refused_naming_the_supported_predicates()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: `PredicateOn::Value | Digest`
    // answered `Ok(AppWaited { satisfied: true })` leaves `one_protocol`
    // green, because its wait asks for a tree. A predicate the adapter cannot
    // evaluate is a refusal naming what it can.
    let (_workspace, adapter, _session, _bus) = harness(
        "browser-wait-predicates",
        ExtrasMode::Detached,
        WindowFallback::Detached,
    )?;
    for on in [PredicateOn::Value, PredicateOn::Digest] {
        let refused = adapter.wait_for(&AppWaitFor {
            target: String::from("browser"),
            predicate: Predicate {
                on,
                expect: String::from("hunter2"),
            },
            deadline_ms: 10,
        });
        match refused {
            Err(AppError::Unsupported {
                target,
                verb,
                capabilities,
            }) => {
                assert_eq!(target, "browser");
                assert!(verb.contains(on.as_str()), "{verb}");
                assert_eq!(
                    capabilities,
                    ["tree", "dom"],
                    "the refusal names the two predicates the adapter does support"
                );
            }
            other => panic!("a `{}` wait was answered: {other:?}", on.as_str()),
        }
    }
    Ok(())
}

/// What a fake extras answers for the full tree.
#[derive(Clone, Copy)]
enum TreeAnswer {
    /// The browser publishes no accessibility tree.
    NoTree,
    /// The browser does not carry `Accessibility.getFullAXTree`.
    Unsupported,
}

/// A `CdpExtras` with no full tree, which records the grant it was given.
struct NoTreeExtras {
    answer: TreeAnswer,
    guarded: Mutex<Option<Vec<String>>>,
}

impl NoTreeExtras {
    const fn new(answer: TreeAnswer) -> Self {
        Self {
            answer,
            guarded: Mutex::new(None),
        }
    }

    fn guard(&self) -> Option<Vec<String>> {
        self.guarded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl CdpExtras for NoTreeExtras {
    fn ax_tree(&self) -> Result<PageNode, BrowserError> {
        match self.answer {
            TreeAnswer::NoTree => Err(BrowserError::NoTree {
                reason: String::from("the page publishes no accessibility tree"),
            }),
            TreeAnswer::Unsupported => Err(BrowserError::Unsupported {
                what: String::from("Accessibility.getFullAXTree"),
            }),
        }
    }

    fn console(&self) -> Result<Vec<ConsoleEntry>, BrowserError> {
        Err(BrowserError::Unsupported {
            what: String::from("console"),
        })
    }

    fn network(&self) -> Result<Vec<NetworkEntry>, BrowserError> {
        Err(BrowserError::Unsupported {
            what: String::from("network"),
        })
    }

    fn act(&self, _action: &SessionAction<'_>) -> Result<(), BrowserError> {
        Err(BrowserError::Unsupported {
            what: String::from("act"),
        })
    }

    fn guard_network(&self, policy: &NetworkPolicy) -> Result<(), BrowserError> {
        *self
            .guarded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(policy.entries());
        Ok(())
    }
}

#[test]
fn a_cdp_extras_with_no_tree_falls_back_to_the_bidi_page_tree()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: the `NoTree | Unsupported` arm
    // replaced by a propagated error leaves every flow green, because the
    // cassette extras always answer a tree. A browser whose extras cannot see
    // the AX tree still drives, which is the reason the companion is optional.
    for answer in [TreeAnswer::NoTree, TreeAnswer::Unsupported] {
        let workspace = replen_base::replen_testkit::TempDir::new("browser-extras-fallback")?;
        let store = ArtifactStore::new(
            workspace.path(),
            workspace
                .path()
                .join(WORKSPACE_MARKER)
                .join("sessions")
                .join("app")
                .join("out"),
        )?;
        let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-extras-fallback")?;
        let session = Arc::new(CassetteSession::new(cassette()?)?);
        let extras = Arc::new(NoTreeExtras::new(answer));
        let adapter = BrowserAdapter::new(
            Arc::clone(&session) as Arc<dyn BrowserSession>,
            Some(Arc::clone(&extras) as Arc<dyn CdpExtras>),
            store,
            profile,
            NetworkPolicy::new(["127.0.0.1:8080"])?,
        )?;
        let tree = adapter
            .inspect(&inspect())
            .map_err(|error| error.to_string())?;
        assert!(tree.has_tree(), "the BiDi page tree answered");
        assert_eq!(
            tree.nodes.first().map(|node| node.node.as_str()),
            Some("r1"),
            "the answer is the page's root"
        );
        assert_eq!(
            tree.nodes.first().map(|node| node.role.as_str()),
            Some("RootWebArea")
        );
        assert_eq!(
            extras.guard(),
            Some(vec![String::from("127.0.0.1:8080")]),
            "the adapter installed the extras' guard with the workspace grant"
        );
    }
    Ok(())
}

/// The refusal a fake answers for a verb the constructor never reaches.
fn unreachable_verb<T>(verb: &str) -> Result<T, BrowserError> {
    Err(BrowserError::Unsupported {
        what: verb.to_owned(),
    })
}

/// A session whose browser will not install the network intercept.
///
/// Only `info` and `guard_network` are reached: the constructor refuses before
/// the adapter can be asked anything else, so every other verb is the
/// unreachable one.
struct GuardRefusingSession;

impl BrowserSession for GuardRefusingSession {
    fn info(&self) -> Result<BrowserInfo, BrowserError> {
        Ok(BrowserInfo {
            target: String::from("browser"),
            name: String::from("chromium"),
            version: String::from("141"),
            webdriver: String::from("bidi"),
        })
    }

    fn guard_network(&self, _policy: &NetworkPolicy) -> Result<(), BrowserError> {
        Err(BrowserError::Refused {
            doing: String::from("network.addIntercept"),
            reason: String::from("this browser does not intercept requests"),
        })
    }

    fn navigate(&self, _url: &str) -> Result<Navigation, BrowserError> {
        unreachable_verb("navigate")
    }

    fn current_url(&self) -> Result<String, BrowserError> {
        unreachable_verb("current_url")
    }

    fn tree(&self) -> Result<PageNode, BrowserError> {
        unreachable_verb("tree")
    }

    fn act(&self, _action: &SessionAction<'_>) -> Result<(), BrowserError> {
        unreachable_verb("act")
    }

    fn dom(&self) -> Result<String, BrowserError> {
        unreachable_verb("dom")
    }

    fn screenshot(&self) -> Result<Vec<u8>, BrowserError> {
        unreachable_verb("screenshot")
    }

    fn wait(
        &self,
        _on: PredicateOn,
        _expect: &str,
        _deadline_ms: u64,
    ) -> Result<bool, BrowserError> {
        unreachable_verb("wait")
    }
}

/// An extras whose domain will not take the block list.
struct GuardRefusingExtras;

impl CdpExtras for GuardRefusingExtras {
    fn ax_tree(&self) -> Result<PageNode, BrowserError> {
        unreachable_verb("ax_tree")
    }

    fn console(&self) -> Result<Vec<ConsoleEntry>, BrowserError> {
        unreachable_verb("console")
    }

    fn network(&self) -> Result<Vec<NetworkEntry>, BrowserError> {
        unreachable_verb("network")
    }

    fn act(&self, _action: &SessionAction<'_>) -> Result<(), BrowserError> {
        unreachable_verb("act")
    }

    fn guard_network(&self, _policy: &NetworkPolicy) -> Result<(), BrowserError> {
        Err(BrowserError::Refused {
            doing: String::from("network.setBlockedURLs"),
            reason: String::from("the domain will not take a block list"),
        })
    }
}

#[test]
fn a_session_that_cannot_install_the_network_guard_is_not_a_target()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: `session.guard_network(&policy)`
    // replaced by `let _ = session.guard_network(&policy);` leaves the whole
    // suite green, because no session in the tree ever returns `Err` there. A
    // browser that will not intercept cannot be a target: a check on the
    // requested document alone would leave every subresource and every redirect
    // hop unchecked, which is the answer boundary this item replaced.
    let workspace = replen_base::replen_testkit::TempDir::new("browser-guard-session")?;
    let store = ArtifactStore::new(workspace.path(), workspace.path().join("out"))?;
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-guard-session")?;
    let refused = BrowserAdapter::new(
        Arc::new(GuardRefusingSession) as Arc<dyn BrowserSession>,
        None,
        store,
        profile,
        NetworkPolicy::new(["127.0.0.1:8080"])?,
    );
    match refused {
        Err(AppError::Failed { target, reason }) => {
            assert_eq!(target, "browser");
            assert!(reason.contains("network.addIntercept"), "{reason}");
            assert!(reason.contains("does not intercept"), "{reason}");
        }
        Err(other) => panic!("the refusal was not the session's own words: {other:?}"),
        Ok(_) => panic!("a browser that will not intercept was accepted as a target"),
    }
    Ok(())
}

#[test]
fn an_extras_that_cannot_install_the_network_guard_is_not_a_target()
-> Result<(), Box<dyn std::error::Error>> {
    // The mutation this test exists to catch: `extras.guard_network(&policy)?`
    // replaced by `let _ = extras.guard_network(&policy);` leaves the suite
    // green, because the cassette extras always accept the grant. The extras
    // are the Chromium connection's own belt, and one that cannot carry it is
    // a connection whose commands reach the network unblocked.
    let workspace = replen_base::replen_testkit::TempDir::new("browser-guard-extras")?;
    let store = ArtifactStore::new(workspace.path(), workspace.path().join("out"))?;
    let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-guard-extras")?;
    let session = Arc::new(CassetteSession::new(cassette()?)?);
    let refused = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        Some(Arc::new(GuardRefusingExtras) as Arc<dyn CdpExtras>),
        store,
        profile,
        NetworkPolicy::new(["127.0.0.1:8080"])?,
    );
    match refused {
        Err(AppError::Failed { target, reason }) => {
            assert_eq!(target, "browser");
            assert!(reason.contains("network.setBlockedURLs"), "{reason}");
        }
        Err(other) => panic!("the refusal was not the extras' own words: {other:?}"),
        Ok(_) => panic!("an extras that will not block was accepted as a target"),
    }
    Ok(())
}
