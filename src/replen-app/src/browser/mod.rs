//! The browser adapter: A6.31's protocol over a `WebDriver` `BiDi` session.
//!
//! A browser is the easy half of driving an application because the page is
//! already a tree. So this adapter is not a second vocabulary: it fills in the
//! protocol's eight verbs, and the words a page answers with - a role, a name,
//! a value, a reference - are the protocol's own node fields.
//!
//! # `BiDi` first, CDP as an extension
//!
//! [`session::BrowserSession`] is the transport seam. The live implementation
//! speaks `WebDriver` `BiDi` over a WebSocket ([`bidi`] over [`websocket`]), and the
//! adapter never builds a CDP message itself. The Chromium extras - the full
//! accessibility tree, the console log and the network log - are
//! [`session::CdpExtras`], an optional companion ([`cdp`]): a browser without
//! Q them still answers every verb, and [`BrowserAdapter::describe`] declares
//! fewer observations rather than returning an empty log.
//!
//! # The page tree is primary, the desktop is the named fallback
//!
//! `inspect` reads the page's own tree. A canvas or an out-of-process frame is
//! one node with nothing under it there, and that node's [`Reach`] says so. When
//! the caller targets such a node, the adapter asks the desktop adapter for the
//! browser window's tree instead and names it in [`crate::replen_proto::app::AppTree::fallback`].
//! An action on a canvas with an `x` and `y` goes to the desktop's coordinate
//! route, and the answer says `via: coordinates`. The substitution is never
//! silent.
//!
//! # Isolation, permissions and bounds
//!
//! - The session owns a [`profile::Profile`]: a fresh directory per session,
//!   deleted when the adapter is dropped. There is no constructor for the
//!   operator's profile.
//! - `browser.net` is a separate permission class, and it is a network
//!   boundary rather than an answer boundary. [`policy::NetworkPolicy`] is
//!   installed as a [`session::NetworkGuard`] before the first page loads:
//!   `BiDi`'s `network.addIntercept` holds every request the page makes - the
//!   document, its subresources and every redirect hop - and the guard
//!   continues a granted URL and fails an unlisted one by name. The requested
//!   URL is checked before the session is asked and the final URL after a
//!   navigation as a second check, but neither is what keeps the page in its
//!   grant. A download is refused by name too, because downloads are blocked by
//!   default.
//! - `inspect` is bounded by [`MAX_DEPTH`] and [`MAX_NODES`]; a `dom` observation
//!   is a file cut at [`MAX_DOM_BYTES`], never HTML in a turn; console and
//!   network logs are bounded and carry no header.
//!
//! # `step` is unsupported, and `hello` says so
//!
//! A browser runs in real time. [`BrowserAdapter::hello`] reports
//! [`crate::replen_proto::app::StepMode::Realtime`] and omits `step` from its
//! capabilities, and [`BrowserAdapter::step`] refuses with the mode it declared.

pub mod bidi;
pub mod cassette;
pub mod cdp;
pub mod launch;
pub mod policy;
pub mod profile;
pub mod session;
pub mod websocket;

use std::sync::Arc;

use crate::replen_proto::Value;
use crate::replen_proto::app::{
    ActVia, AppAct, AppActed, AppDescribed, AppHello, AppInspect, AppNode, AppObserve, AppObserved,
    AppPostcondition, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree,
    AppWaitFor, AppWaited, Coupling, Observation, PredicateOn, REDACTED, StepMode, is_secret_role,
};
use serde_json::json;

use crate::replen_app::CONTROL_ACTION;
use crate::replen_app::adapter::{Adapter, AppError};
use crate::replen_app::artifact::ArtifactStore;
use crate::replen_app::browser::policy::{NET_ACTION, NetworkPolicy};
use crate::replen_app::browser::profile::Profile;
use crate::replen_app::browser::session::{
    BrowserInfo, BrowserSession, CdpExtras, ConsoleEntry, Navigation, NetworkEntry, PageNode,
    Reach, SessionAction,
};

/// The actions a browser target declares.
///
/// The set is closed, and each word has a postcondition this module can
/// evaluate. `navigate` takes `url`; `click` takes `node`, or `role` and `name`,
/// and optionally `x` and `y` for the desktop fallback; `type` takes the same
/// locator plus `text`; `press` takes `key`.
pub const DECLARED_ACTIONS: &[&str] = &["click", "navigate", "press", "type"];

/// The observations every `BiDi` session can produce.
pub const BASE_OBSERVATIONS: &[&str] = &["dom", "screenshot", "ui_tree"];

/// The observations the Chromium extras add.
pub const CDP_OBSERVATIONS: &[&str] = &["console", "network"];

/// How deep a page walk goes before it is cut.
pub const MAX_DEPTH: u32 = 12;

/// How many nodes one page read returns before it is cut.
pub const MAX_NODES: usize = 400;

/// How many bytes of a DOM a `dom` observation keeps.
pub const MAX_DOM_BYTES: usize = 64 * 1024;

/// How many console entries one observation returns.
pub const MAX_CONSOLE: usize = 64;

/// How many network entries one observation returns.
pub const MAX_NETWORK: usize = 64;

/// The largest text one console entry or network URL carries.
pub const MAX_TEXT_BYTES: usize = 1024;

/// A desktop adapter and the window target it answers for.
///
/// The browser adapter holds this rather than reimplementing the desktop's
/// coordinate route: the fallback is literally the desktop adapter over the
/// browser's window, which is what the item asks for.
pub struct Fallback {
    adapter: Arc<dyn Adapter>,
    target: String,
}

impl Fallback {
    /// The desktop adapter, and the target name of the browser window.
    #[must_use]
    pub fn new(adapter: Arc<dyn Adapter>, target: impl Into<String>) -> Self {
        Self {
            adapter,
            target: target.into(),
        }
    }

    /// The target name the fallback answers for.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }
}

/// The browser adapter: one protocol, one `BiDi` session, one profile.
pub struct BrowserAdapter {
    session: Arc<dyn BrowserSession>,
    extras: Option<Arc<dyn CdpExtras>>,
    store: ArtifactStore,
    info: BrowserInfo,
    profile: Profile,
    policy: NetworkPolicy,
    fallback: Option<Fallback>,
}

impl BrowserAdapter {
    /// An adapter over `session`, writing its artifacts through `store`.
    ///
    /// The profile is taken by value and kept for the adapter's lifetime: its
    /// drop is what discards the cookies and storage the session created.
    ///
    /// # Errors
    ///
    /// [`AppError::Failed`] when the session cannot name itself. `hello` cannot
    /// fail in the protocol, so the name is read once here rather than at every
    /// call.
    pub fn new(
        session: Arc<dyn BrowserSession>,
        extras: Option<Arc<dyn CdpExtras>>,
        store: ArtifactStore,
        profile: Profile,
        policy: NetworkPolicy,
    ) -> Result<Self, AppError> {
        let info = session
            .info()
            .map_err(|error| Self::session_error("browser", &error))?;
        // The grant is installed before this constructor returns, so the first
        // page the adapter loads is already intercepted. A session that cannot
        // intercept is not a target: a check on the requested document alone
        // would leave every subresource and every redirect hop unchecked.
        session
            .guard_network(&policy)
            .map_err(|error| Self::session_error(&info.target, &error))?;
        if let Some(extras) = &extras {
            extras
                .guard_network(&policy)
                .map_err(|error| Self::session_error(&info.target, &error))?;
        }
        Ok(Self {
            session,
            extras,
            store,
            info,
            profile,
            policy,
            fallback: None,
        })
    }

    /// A session failure as the protocol's refusal.
    ///
    /// A URL the network guard refused is a permission denial naming
    /// `browser.net` and the URL, not a `tool.failed` sentence about a broken
    /// browser. Every other session error keeps the session's own words.
    fn session_error(target: &str, error: &session::BrowserError) -> AppError {
        match error {
            session::BrowserError::Denied { .. } => AppError::Denied {
                action: NET_ACTION.to_owned(),
                resource: target.to_owned(),
                reason: error.to_string(),
            },
            _ => AppError::failed(target, error.to_string()),
        }
    }

    /// The same adapter with a desktop fallback for a canvas or a foreign frame.
    #[must_use]
    pub fn with_fallback(mut self, fallback: Fallback) -> Self {
        self.fallback = Some(fallback);
        self
    }

    /// The profile this session runs in.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The capability words this adapter declares.
    fn capability_words() -> Vec<String> {
        let mut words = vec![
            String::from("act"),
            String::from("inspect"),
            String::from("observe"),
            String::from("snapshot"),
            String::from("wait_for"),
        ];
        words.sort();
        words
    }

    /// The observation words, which depend on whether CDP is attached.
    fn observation_words(&self) -> Vec<String> {
        let mut words: Vec<String> = BASE_OBSERVATIONS
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        if self.extras.is_some() {
            words.extend(CDP_OBSERVATIONS.iter().map(|word| (*word).to_owned()));
        }
        words.sort();
        words
    }

    /// The page tree after the bounded, redacted walk, or the fallback's tree.
    fn read_tree(&self, params: &AppInspect) -> Result<AppTree, AppError> {
        let target = params.target.as_str();
        let root = self.read_page_tree(target)?;
        let start = match params.path.as_deref() {
            Some(path) => root.find(path).ok_or_else(|| {
                AppError::invalid(
                    "path",
                    format!("`{path}` is not a reference the page tree holds"),
                )
            })?,
            None => &root,
        };
        if !start.reach.reachable() {
            return self.fallback_tree(target, params, start);
        }
        let depth = params.depth.unwrap_or(MAX_DEPTH);
        let mut budget = MAX_NODES;
        let mut truncated = false;
        let nodes = bounded(
            start,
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

    /// The page's own tree, from CDP when it is attached and `BiDi` otherwise.
    fn read_page_tree(&self, target: &str) -> Result<PageNode, AppError> {
        if let Some(extras) = &self.extras {
            match extras.ax_tree() {
                Ok(tree) => return Ok(tree),
                // The extras answer "no full tree" on a browser that does not
                // expose one; the BiDi page tree is still the primary read.
                Err(
                    session::BrowserError::NoTree { .. }
                    | session::BrowserError::Unsupported { .. },
                ) => {}
                Err(error) => return Err(Self::session_error(target, &error)),
            }
        }
        self.session
            .tree()
            .map_err(|error| Self::session_error(target, &error))
    }

    /// The desktop tree for the browser window, named as the fallback.
    fn fallback_tree(
        &self,
        target: &str,
        params: &AppInspect,
        unreachable: &PageNode,
    ) -> Result<AppTree, AppError> {
        let Some(fallback) = &self.fallback else {
            return Ok(AppTree::absent(
                target,
                format!(
                    "the page tree cannot reach `{}` ({}), and no desktop fallback is configured",
                    unreachable.reference,
                    unreachable.reach.as_str()
                ),
            ));
        };
        let mut tree = fallback
            .adapter
            .inspect(&AppInspect {
                target: fallback.target.clone(),
                path: None,
                filter: params.filter.clone(),
                depth: params.depth,
            })
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        target.clone_into(&mut tree.target);
        tree.fallback = Some(fallback.target.clone());
        Ok(tree)
    }

    /// Resolve a caller's locator to a page reference.
    fn resolve(
        &self,
        args: &std::collections::BTreeMap<String, Value>,
    ) -> Result<String, AppError> {
        if let Some(reference) = args.get("node").and_then(Value::as_str) {
            return Ok(reference.to_owned());
        }
        let role = args.get("role").and_then(Value::as_str);
        let name = args.get("name").and_then(Value::as_str);
        match (role, name) {
            (Some(role), Some(name)) => {
                let root = self
                    .session
                    .tree()
                    .map_err(|error| Self::session_error("browser", &error))?;
                root.locate(role, name)
                    .map(|node| node.reference.clone())
                    .ok_or_else(|| {
                        AppError::invalid(
                            "args",
                            format!("no node has role `{role}` and name `{name}`"),
                        )
                    })
            }
            _ => Err(AppError::invalid(
                "args",
                "an action names a `node` reference, or a `role` and a `name`",
            )),
        }
    }

    /// The redacted digest of the page tree, so "the page changed" is a number.
    fn digest(&self, target: &str) -> Result<String, AppError> {
        let root = self.read_page_tree(target)?;
        let mut budget = MAX_NODES;
        let mut truncated = false;
        let nodes = bounded(&root, MAX_DEPTH, None, &mut budget, &mut truncated);
        let bytes = serde_json::to_vec(&nodes)
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    /// The postcondition for a click or a press: the page changed.
    fn changed(&self, target: &str, before: &str) -> Result<AppPostcondition, AppError> {
        let after = self.digest(target)?;
        let changed = before != after;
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

    /// The postcondition for a `type`: the element holds the text.
    fn typed(
        &self,
        target: &str,
        reference: &str,
        text: &str,
    ) -> Result<AppPostcondition, AppError> {
        let root = self.read_page_tree(target)?;
        let node = root.find(reference).ok_or_else(|| {
            AppError::invalid(
                "args",
                format!("`{reference}` is not a node after the action"),
            )
        })?;
        let held = node.value.clone().unwrap_or_default();
        let satisfied = held == text;
        let secret = is_secret_role(&node.role);
        let (expect, observed) = if secret {
            (REDACTED.to_owned(), REDACTED.to_owned())
        } else {
            (text.to_owned(), held)
        };
        Ok(AppPostcondition {
            check: String::from("value"),
            expect,
            observed,
            satisfied,
            waited_ms: 0,
        })
    }

    /// The postcondition for a `navigate`: the page is where the caller asked.
    fn navigated(requested: &str, final_url: &str) -> AppPostcondition {
        AppPostcondition {
            check: String::from("url"),
            expect: requested.to_owned(),
            observed: final_url.to_owned(),
            satisfied: final_url == requested,
            waited_ms: 0,
        }
    }

    /// The bytes of a DOM observation, cut at [`MAX_DOM_BYTES`] on a char boundary.
    fn cut_dom(dom: &str) -> (&str, bool) {
        if dom.len() <= MAX_DOM_BYTES {
            return (dom, false);
        }
        let mut end = MAX_DOM_BYTES;
        while end > 0 && !dom.is_char_boundary(end) {
            end -= 1;
        }
        (&dom[..end], true)
    }

    /// One bounded text field, cut at a char boundary.
    fn cut_text(text: &str) -> String {
        if text.len() <= MAX_TEXT_BYTES {
            return text.to_owned();
        }
        let mut end = MAX_TEXT_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &text[..end])
    }

    /// The extras, or the refusal that says why this session has none.
    fn extras(&self, target: &str, what: Observation) -> Result<&Arc<dyn CdpExtras>, AppError> {
        self.extras.as_ref().ok_or_else(|| AppError::Unsupported {
            target: target.to_owned(),
            verb: what.as_str().to_owned(),
            capabilities: self.observation_words(),
        })
    }
}

impl Adapter for BrowserAdapter {
    fn hello(&self) -> AppHello {
        AppHello {
            name: format!("bidi-{}", self.info.name),
            version: self.info.version.clone(),
            kind: String::from("browser"),
            capabilities: Self::capability_words(),
            step_mode: StepMode::Realtime,
            profile: Some(self.profile.id().to_owned()),
        }
    }

    fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
        Ok(vec![AppTarget {
            target: self.info.target.clone(),
            kind: String::from("browser"),
            step_mode: StepMode::Realtime,
            capabilities: Self::capability_words(),
        }])
    }

    fn describe(&self, target: &str) -> Result<AppDescribed, AppError> {
        Ok(AppDescribed {
            target: target.to_owned(),
            hello: self.hello(),
            actions: DECLARED_ACTIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            observations: self.observation_words(),
            permissions: vec![CONTROL_ACTION.to_owned(), NET_ACTION.to_owned()],
        })
    }

    fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
        self.read_tree(params)
    }

    fn act(&self, params: &AppAct) -> Result<AppActed, AppError> {
        let target = params.target.as_str();
        match params.action.as_str() {
            "navigate" => {
                let url = params
                    .args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        AppError::invalid("args", "`navigate` takes the `url` to load")
                    })?;
                let granted = self.policy.check(url).map_err(|refusal| AppError::Denied {
                    action: NET_ACTION.to_owned(),
                    resource: target.to_owned(),
                    reason: refusal.to_string(),
                })?;
                let navigation = self
                    .session
                    .navigate(&granted.render())
                    .map_err(|error| Self::session_error(target, &error))?;
                match navigation {
                    Navigation::Document { url: final_url } => {
                        // A redirect is a second URL, and the allowlist is
                        // checked against the one the browser settled on. A
                        // check on the requested URL only would let an allowed
                        // host redirect to an unlisted one.
                        self.policy
                            .check(&final_url)
                            .map_err(|refusal| AppError::Denied {
                                action: NET_ACTION.to_owned(),
                                resource: target.to_owned(),
                                reason: format!(
                                    "the navigation was redirected to an unlisted URL: {refusal}"
                                ),
                            })?;
                        let post = Self::navigated(&granted.render(), &final_url);
                        Ok(AppActed {
                            target: target.to_owned(),
                            action: params.action.clone(),
                            ok: post.satisfied,
                            via: ActVia::Element,
                            post,
                        })
                    }
                    Navigation::Download { url } => Err(AppError::Denied {
                        action: String::from("browser.download"),
                        resource: target.to_owned(),
                        reason: format!(
                            "`{url}` would download a file, and downloads are blocked by default"
                        ),
                    }),
                }
            }
            "click" | "type" | "press" => self.element_action(params),
            other => Err(AppError::UndeclaredAction {
                target: target.to_owned(),
                action: other.to_owned(),
                declared: DECLARED_ACTIONS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            }),
        }
    }

    fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError> {
        let target = params.target.as_str();
        match params.what {
            Observation::Screenshot => {
                let bytes = self
                    .session
                    .screenshot()
                    .map_err(|error| Self::session_error(target, &error))?;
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
            Observation::Dom => {
                let dom = self
                    .session
                    .dom()
                    .map_err(|error| Self::session_error(target, &error))?;
                let url = self
                    .session
                    .current_url()
                    .map_err(|error| Self::session_error(target, &error))?;
                let (kept, truncated) = Self::cut_dom(&dom);
                let artifact = self.store.write(
                    "dom",
                    &format!("{target}.dom.html"),
                    "text/html",
                    kept.as_bytes(),
                )?;
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Tree,
                    artifact: Some(artifact),
                    // The value names the cut and never carries the document: a
                    // whole page in a turn is the thing the artifact exists to
                    // prevent.
                    value: Some(json!({
                        "url": url,
                        "cut": kept.len(),
                        "truncated": truncated,
                    })),
                })
            }
            Observation::UiTree => {
                let tree = self.read_tree(&AppInspect {
                    target: target.to_owned(),
                    ..AppInspect::default()
                })?;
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
            Observation::Console => {
                let extras = self.extras(target, params.what)?;
                let entries = extras
                    .console()
                    .map_err(|error| Self::session_error(target, &error))?;
                let value = bounded_console(&entries);
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Tree,
                    artifact: None,
                    value: Some(value),
                })
            }
            Observation::Network => {
                let extras = self.extras(target, params.what)?;
                let entries = extras
                    .network()
                    .map_err(|error| Self::session_error(target, &error))?;
                let value = bounded_network(&entries);
                Ok(AppObserved {
                    target: target.to_owned(),
                    what: params.what,
                    level: Coupling::Tree,
                    artifact: None,
                    value: Some(value),
                })
            }
            Observation::Trace => Err(AppError::Unsupported {
                target: target.to_owned(),
                verb: params.what.as_str().to_owned(),
                capabilities: self.observation_words(),
            }),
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
        let root = self.read_page_tree(target)?;
        let url = self
            .session
            .current_url()
            .map_err(|error| Self::session_error(target, &error))?;
        let mut budget = MAX_NODES;
        let mut truncated = false;
        let nodes = bounded(&root, MAX_DEPTH, None, &mut budget, &mut truncated);
        let bytes = serde_json::to_vec(&json!({
            "url": url,
            "nodes": nodes,
            "truncated": truncated,
        }))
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
        match params.predicate.on {
            PredicateOn::Tree | PredicateOn::Dom => {
                let satisfied = self
                    .session
                    .wait(
                        params.predicate.on,
                        &params.predicate.expect,
                        params.deadline_ms,
                    )
                    .map_err(|error| Self::session_error(target, &error))?;
                Ok(AppWaited {
                    target: target.to_owned(),
                    satisfied,
                    waited_ms: 0,
                    level: Coupling::Tree,
                })
            }
            PredicateOn::Value | PredicateOn::Digest => Err(AppError::Unsupported {
                target: target.to_owned(),
                verb: format!("wait_for on a {}", params.predicate.on.as_str()),
                capabilities: vec![String::from("tree"), String::from("dom")],
            }),
        }
    }
}

impl BrowserAdapter {
    /// The click, type and press half of [`Adapter::act`].
    fn element_action(&self, params: &AppAct) -> Result<AppActed, AppError> {
        let target = params.target.as_str();
        if params.action == "press" {
            let key = params
                .args
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::invalid("args", "`press` takes the `key` to press"))?;
            let before = self.digest(target)?;
            self.session
                .act(&SessionAction::Press { key })
                .map_err(|error| Self::session_error(target, &error))?;
            let post = self.changed(target, &before)?;
            return Ok(AppActed {
                target: target.to_owned(),
                action: params.action.clone(),
                ok: post.satisfied,
                via: ActVia::Element,
                post,
            });
        }

        let reference = self.resolve(&params.args)?;
        let root = self.read_page_tree(target)?;
        let node = root.find(&reference).ok_or_else(|| {
            AppError::invalid(
                "args",
                format!("`{reference}` is not a reference the page tree holds"),
            )
        })?;
        if !node.reach.reachable() {
            return self.fallback_action(params, node);
        }

        match params.action.as_str() {
            "click" => {
                let before = self.digest(target)?;
                self.deliver(
                    target,
                    &reference,
                    SessionAction::Click {
                        reference: &reference,
                    },
                )?;
                let post = self.changed(target, &before)?;
                Ok(AppActed {
                    target: target.to_owned(),
                    action: params.action.clone(),
                    ok: post.satisfied,
                    via: ActVia::Element,
                    post,
                })
            }
            "type" => {
                let text = params
                    .args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AppError::invalid("args", "`type` takes the `text` to type"))?;
                self.deliver(
                    target,
                    &reference,
                    SessionAction::Type {
                        reference: &reference,
                        text,
                    },
                )?;
                let post = self.typed(target, &reference, text)?;
                Ok(AppActed {
                    target: target.to_owned(),
                    action: params.action.clone(),
                    ok: post.satisfied,
                    via: ActVia::Element,
                    post,
                })
            }
            _ => Err(AppError::UndeclaredAction {
                target: target.to_owned(),
                action: params.action.clone(),
                declared: DECLARED_ACTIONS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            }),
        }
    }

    /// Deliver an action by the route its reference belongs to.
    ///
    /// An `ax:` reference came from the Chromium extras, so its action goes over
    /// CDP; a page-tree reference goes over the `BiDi` session. The caller sees one
    /// answer either way.
    fn deliver(
        &self,
        target: &str,
        reference: &str,
        action: SessionAction<'_>,
    ) -> Result<(), AppError> {
        let delivered = if reference.starts_with("ax:") {
            let extras = self.extras.as_ref().ok_or_else(|| AppError::Unsupported {
                target: target.to_owned(),
                verb: String::from("act on an ax reference"),
                capabilities: self.observation_words(),
            })?;
            extras.act(&action)
        } else {
            self.session.act(&action)
        };
        delivered.map_err(|error| Self::session_error(target, &error))
    }

    /// The desktop's coordinate route for a canvas or a foreign frame.
    fn fallback_action(&self, params: &AppAct, node: &PageNode) -> Result<AppActed, AppError> {
        let target = params.target.as_str();
        let Some(fallback) = &self.fallback else {
            return Err(AppError::invalid(
                "args",
                format!(
                    "`{}` is a {} the page tree cannot reach, and no desktop fallback is configured",
                    node.reference,
                    node.reach.as_str()
                ),
            ));
        };
        let x = params.args.get("x").and_then(Value::as_i64);
        let y = params.args.get("y").and_then(Value::as_i64);
        let (Some(x), Some(y)) = (x, y) else {
            return Err(AppError::invalid(
                "args",
                "a canvas action names the `x` and `y` the desktop fallback should click",
            ));
        };
        let mut args = std::collections::BTreeMap::new();
        args.insert(String::from("x"), Value::from(x));
        args.insert(String::from("y"), Value::from(y));
        let acted = fallback
            .adapter
            .act(&AppAct {
                target: fallback.target.clone(),
                action: String::from("point"),
                args,
            })
            .map_err(|error| AppError::failed(target, error.to_string()))?;
        Ok(AppActed {
            target: target.to_owned(),
            action: params.action.clone(),
            ok: acted.ok,
            via: ActVia::Coordinates,
            post: acted.post,
        })
    }
}

/// The bounded, filtered, redacted walk over a page tree.
fn bounded(
    node: &PageNode,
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
        node.role.contains(needle) || name.contains(needle) || node.reference == needle
    });
    if !matches {
        let mut found = Vec::new();
        for child in &node.children {
            found.extend(bounded(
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
            children.extend(bounded(child, depth - 1, None, budget, truncated));
        }
        children
    };
    vec![AppNode {
        node: node.reference.clone(),
        role: node.role.clone(),
        name,
        states: node.states.clone(),
        actions: node.actions.clone(),
        redacted,
        children,
    }]
}

/// The console entries as a bounded value.
fn bounded_console(entries: &[ConsoleEntry]) -> Value {
    let start = entries.len().saturating_sub(MAX_CONSOLE);
    Value::Array(
        entries[start..]
            .iter()
            .map(|entry| {
                json!({
                    "level": entry.level,
                    "text": BrowserAdapter::cut_text(&entry.text),
                })
            })
            .collect(),
    )
}

/// The network entries as a bounded value, with no header.
fn bounded_network(entries: &[NetworkEntry]) -> Value {
    let start = entries.len().saturating_sub(MAX_NETWORK);
    Value::Array(
        entries[start..]
            .iter()
            .map(|entry| {
                json!({
                    "method": entry.method,
                    "url": BrowserAdapter::cut_text(&entry.url),
                    "status": entry.status,
                    "resource": entry.resource,
                    "mime": entry.mime,
                })
            })
            .collect(),
    )
}

/// The reach of a node as the protocol's level: a page tree is a tree even
/// when the node inside it is a canvas. It exists so a caller reading a
/// recorded tree sees the same word the adapter acts on.
#[must_use]
pub const fn reachable(node: &PageNode) -> bool {
    matches!(node.reach, Reach::Tree)
}
