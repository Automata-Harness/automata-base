//! The live tier: a real browser against a page this test serves.
//!
//! The offline gate cannot run this file - it needs a browser and a socket - so
//! the test is `#[ignore]` and the cassette is the gate's proof. Run it by hand
//! in an environment that has a BiDi-capable remote end:
//!
//! ```text
//! REPLEN_BIDI_URL=ws://127.0.0.1:9222/session cargo test -p replen-app \
//!     --test browser_live -- --ignored --nocapture
//! ```
//!
//! or name a program that prints its endpoint on stderr:
//!
//! ```text
//! REPLEN_BROWSER=firefox cargo test -p replen-app --test browser_live -- --ignored
//! ```
//!
//! The page is served by the test on loopback, and the adapter's allowlist is
//! that one authority, so the live flow exercises the same `browser.net` check
//! the cassette does. `REPLEN_CDP_URL` attaches the Chromium extras when the
//! environment has a page-level CDP endpoint; without it the live flow still
//! proves every base observation.
//!
//! A host with no browser is an environmental limit, not a pass: the test says
//! which names it tried and fails. It is never run by `offline.sh`.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use replen_base::replen_app::adapter::Adapter;
use replen_base::replen_app::artifact::ArtifactStore;
use replen_base::replen_app::browser::BrowserAdapter;
use replen_base::replen_app::browser::bidi::BidiSession;
use replen_base::replen_app::browser::cdp::CdpClient;
use replen_base::replen_app::browser::launch::{Browser, Launch};
use replen_base::replen_app::browser::policy::NetworkPolicy;
use replen_base::replen_app::browser::profile::Profile;
use replen_base::replen_app::browser::session::{BrowserSession, CdpExtras};
use replen_base::replen_app::browser::websocket::WsTransport;
use replen_base::replen_proto::Value;
use replen_base::replen_proto::app::{AppAct, AppInspect, AppObserve, Observation};

/// The page the live browser loads.
const PAGE: &str = "<!doctype html><html><head><title>Live</title></head><body>\
<h1>Live page</h1>\
<input aria-label=\"Name\" type=\"text\">\
<button onclick=\"document.querySelector('h1').textContent='Done'\">Submit</button>\
<canvas aria-label=\"Avatar\"></canvas>\
</body></html>";

/// A tiny loopback HTTP server, stopped by a wake connection rather than a poll.
struct PageServer {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PageServer {
    fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Ok(Self {
            address,
            stop,
            thread: Some(thread),
        })
    }

    fn url(&self) -> String {
        format!("http://{}/", self.address)
    }

    fn authority(&self) -> String {
        self.address.to_string()
    }
}

impl Drop for PageServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(2));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A program that prints a `BiDi` endpoint, when one is installed.
///
/// Chromium is deliberately not probed: its binary prints a `DevTools` (CDP)
/// URL, and `BidiSession::new` opens with `session.new`. A `BiDi` driver or
/// `REPLEN_BIDI_URL` is this tier's route; `REPLEN_BROWSER` still names an explicit
/// program, provided that program prints a `BiDi` endpoint.
fn browser() -> Option<String> {
    if let Ok(program) = std::env::var("REPLEN_BROWSER") {
        return Some(program);
    }
    ["firefox", "firefox-esr"].iter().find_map(|name| {
        let output = std::process::Command::new("which")
            .arg(name)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .filter(|path| !path.is_empty())
    })
}

#[test]
#[ignore = "needs a real browser; set REPLEN_BIDI_URL or REPLEN_BROWSER"]
fn a_live_browser_drives_a_local_page() -> Result<(), Box<dyn std::error::Error>> {
    let (server, workspace, adapter, mut launched) = live_browser()?;
    drive_live_page(&adapter, &server)?;
    observe_live_page(&adapter, &workspace)?;
    if let Some(browser) = launched.take() {
        browser.stop()?;
    }
    Ok(())
}

/// The page server, workspace, adapter and a launched browser when one was
/// started.
type LiveBrowser = (
    PageServer,
    replen_base::replen_testkit::TempDir,
    BrowserAdapter,
    Option<Browser>,
);

/// Start the page server, the browser (when needed) and the adapter.
fn live_browser() -> Result<LiveBrowser, Box<dyn std::error::Error>> {
    let server = PageServer::start()?;
    let workspace = replen_base::replen_testkit::TempDir::new("browser-live")?;
    let profile = Profile::fresh(&workspace.path().join("profiles"), "live")?;

    let mut launched = None;
    let endpoint = if let Ok(endpoint) = std::env::var("REPLEN_BIDI_URL") {
        endpoint
    } else {
        let program = browser().ok_or(
            "no browser: set REPLEN_BIDI_URL to a BiDi endpoint, or REPLEN_BROWSER to a program \
                 that prints one (tried firefox, firefox-esr)",
        )?;
        let headless = std::env::var_os("REPLEN_BROWSER_HEADLESS").is_some();
        let mode = if headless {
            replen_base::replen_app::browser::launch::BrowserMode::Headless
        } else {
            replen_base::replen_app::browser::launch::BrowserMode::Windowed
        };
        let browser = Launch::new(program, &profile).with_headless(mode).start()?;
        let endpoint = browser.ws_url().to_owned();
        launched = Some(browser);
        endpoint
    };

    let transport = Arc::new(WsTransport::connect(&endpoint)?);
    let session = Arc::new(BidiSession::new(
        Arc::clone(&transport) as Arc<dyn replen_base::replen_app::browser::session::Transport>,
        "browser",
    )?);
    let extras: Option<Arc<dyn CdpExtras>> = match std::env::var("REPLEN_CDP_URL") {
        Ok(url) => {
            let cdp = WsTransport::connect(&url)?;
            Some(Arc::new(CdpClient::new(Arc::new(cdp))?) as Arc<dyn CdpExtras>)
        }
        Err(_) => None,
    };
    let store = ArtifactStore::new(
        workspace.path(),
        workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("sessions")
            .join("app")
            .join("out"),
    )?;
    let adapter = BrowserAdapter::new(
        Arc::clone(&session) as Arc<dyn BrowserSession>,
        extras,
        store,
        profile,
        NetworkPolicy::new([server.authority()])?,
    )?;
    Ok((server, workspace, adapter, launched))
}

/// Navigate, read the tree, type, click and wait for the page's mutation.
fn drive_live_page(
    adapter: &BrowserAdapter,
    server: &PageServer,
) -> Result<(), Box<dyn std::error::Error>> {
    // Navigate to the page this test serves, then read it.
    let mut args = std::collections::BTreeMap::new();
    args.insert(String::from("url"), Value::String(server.url()));
    let navigated = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("navigate"),
        args,
    })?;
    assert!(navigated.ok, "the page loaded: {:?}", navigated.post);

    let tree = adapter.inspect(&AppInspect {
        target: String::from("browser"),
        ..AppInspect::default()
    })?;
    assert!(tree.has_tree(), "the live page publishes a tree");
    let entry = tree
        .nodes
        .iter()
        .flat_map(|root| root.children.iter())
        .find(|node| node.role == "text entry")
        .ok_or("the page has a text entry")?;
    assert_eq!(entry.name, "Name");

    // Type into the field, click the button by role and name, and wait for the
    // page's own mutation rather than a sleep.
    let mut args = std::collections::BTreeMap::new();
    args.insert(
        String::from("role"),
        Value::String(String::from("text entry")),
    );
    args.insert(String::from("name"), Value::String(String::from("Name")));
    args.insert(String::from("text"), Value::String(String::from("ada")));
    let typed = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("type"),
        args,
    })?;
    assert!(typed.ok, "the field held the text: {:?}", typed.post);

    let mut args = std::collections::BTreeMap::new();
    args.insert(
        String::from("role"),
        Value::String(String::from("push button")),
    );
    args.insert(String::from("name"), Value::String(String::from("Submit")));
    let clicked = adapter.act(&AppAct {
        target: String::from("browser"),
        action: String::from("click"),
        args,
    })?;
    assert!(clicked.ok, "the click changed the page: {:?}", clicked.post);

    let waited = adapter.wait_for(&replen_base::replen_proto::app::AppWaitFor {
        target: String::from("browser"),
        predicate: replen_base::replen_proto::app::Predicate {
            on: replen_base::replen_proto::app::PredicateOn::Tree,
            expect: String::from("Done"),
        },
        deadline_ms: 5_000,
    })?;
    assert!(waited.satisfied, "the page reached `Done`");
    Ok(())
}

/// A screenshot and a DOM read are artifacts under the workspace.
fn observe_live_page(
    adapter: &BrowserAdapter,
    workspace: &replen_base::replen_testkit::TempDir,
) -> Result<(), Box<dyn std::error::Error>> {
    // A screenshot is an artifact, and the DOM is a file rather than a turn.
    let shot = adapter.observe(&AppObserve {
        target: String::from("browser"),
        what: Observation::Screenshot,
    })?;
    assert!(shot.artifact.is_some(), "the screenshot is an artifact");
    let dom = adapter.observe(&AppObserve {
        target: String::from("browser"),
        what: Observation::Dom,
    })?;
    let artifact = dom.artifact.as_ref().ok_or("the DOM is an artifact")?;
    let document = std::fs::read(workspace.path().join(&artifact.path))?;
    assert!(
        String::from_utf8_lossy(&document).contains("Live page"),
        "the artifact holds the served page"
    );
    Ok(())
}
