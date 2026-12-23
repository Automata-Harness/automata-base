//! The browser seam: what the adapter asks of a browser, in `BiDi`'s words.
//!
//! The adapter above this module is ordinary code; the session below it is one
//! `WebDriver` `BiDi` connection in the live tier and one recorded page offline.
//! That split is the same one the desktop adapter makes with `Bus` and the
//! engine adapter makes with `Bridge`, and it exists for the same reason: the
//! offline gate has no browser, no display and no network, so a test that needs
//! them is a test that runs nowhere.
//!
//! # `BiDi` is the transport
//!
//! Every verb here is a `BiDi` command: `browsingContext.navigate`,
//! `script.evaluate`, `input.performActions`, `browsingContext.captureScreenshot`.
//! [`crate::browser::bidi`] builds those messages over a [`Transport`], and the
//! adapter never sees a CDP shape. The Chromium extras - the full accessibility
//! tree, the console log and the network log - are a separate, optional
//! [`CdpExtras`] companion, so a browser without CDP still drives; it just
//! declares fewer observations.
//!
//! # What a session must not decide
//!
//! A session does not gate, bound, allow-list or redact an answer for the
//! caller's sake: it reports what the browser said, and the adapter applies the
//! permission, the bounds and the redaction. Three rules are the session's
//! because only it can keep them:
//!
//! - A predicate compared by [`BrowserSession::wait`] runs against a redacted
//!   tree, never a raw one. A caller's predicate is input, and a predicate
//!   matched against a password value answers whether a guessed secret is on
//!   screen.
//! - A DOM read strips password values before it returns or compares, in the
//!   browser, because the adapter cannot parse HTML and must not have to.
//! - The network grant is a boundary, not an answer. [`BrowserSession::guard_network`]
//!   installs the intercept before the first page loads, and [`NetworkGuard`]
//!   answers every request a page makes: continue a granted URL, fail an
//!   unlisted one by name. A check on the requested document alone would let a
//!   page's subresources and a redirect reach a host the workspace never
//!   granted.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use automata_proto::app::PredicateOn;

use crate::browser::policy::{NetRefusal, NetworkPolicy};

/// What the browser is, and which target this session answers for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserInfo {
    /// The adapter's target name: what every other verb takes in `target`.
    pub target: String,
    /// The browser, by name: `chromium`, `firefox`, a project's own.
    pub name: String,
    /// The browser's version, as the remote end reported it.
    pub version: String,
    /// The `WebDriver` version, when the remote end named one.
    pub webdriver: String,
}

/// What a navigation did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Navigation {
    /// The document loaded at this URL.
    Document {
        /// The final URL, after redirects.
        url: String,
    },
    /// The URL would have downloaded a file.
    ///
    /// A session reports this instead of following it because downloads are
    /// blocked by default: the adapter refuses the navigation by name rather
    /// than letting a file land in a profile nobody watches.
    Download {
        /// The URL the download would have come from.
        url: String,
    },
}

impl Navigation {
    /// The URL the navigation settled on.
    #[must_use]
    pub fn url(&self) -> &str {
        match self {
            Navigation::Document { url } | Navigation::Download { url } => url,
        }
    }
}

/// How much of a page node the page tree can see.
///
/// It is a property of the node, not of the call: a canvas is one node with
/// nothing under it in every read, and an out-of-process frame is the same.
/// The adapter turns this into the desktop fallback or into an `absent` answer,
/// so a caller is never handed an empty subtree that reads as an empty screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// The page's own tree reaches the node and its children.
    #[default]
    Tree,
    /// The node is a canvas: the page publishes one node and no contents.
    Canvas,
    /// The node is a frame another process owns, and the page cannot cross it.
    CrossOriginFrame,
}

impl Reach {
    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Reach::Tree => "tree",
            Reach::Canvas => "canvas",
            Reach::CrossOriginFrame => "cross_origin_frame",
        }
    }

    /// Whether the page's tree can see the node's contents.
    #[must_use]
    pub const fn reachable(self) -> bool {
        matches!(self, Reach::Tree)
    }
}

/// One node of a page's tree, as a session reports it.
///
/// The shape is the protocol's `AppNode` plus a value and a [`Reach`], because
/// a session reports what the browser knows and the adapter decides what a
/// caller may see. `reference` is the stable name `act` uses; it is the
/// session's to mint, and it is valid until the page navigates or re-renders
/// past it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageNode {
    /// The stable reference.
    pub reference: String,
    /// The node's role, in the accessibility vocabulary.
    pub role: String,
    /// Its accessible name.
    pub name: String,
    /// Its value, for a field that holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The states it is in.
    #[serde(default)]
    pub states: Vec<String>,
    /// The actions it declares, sorted.
    #[serde(default)]
    pub actions: Vec<String>,
    /// How much of the node the page tree can see.
    #[serde(default = "tree_reach")]
    pub reach: Reach,
    /// The children the page tree can see.
    #[serde(default)]
    pub children: Vec<PageNode>,
}

/// The default reach for a recorded node: the page's tree.
fn tree_reach() -> Reach {
    Reach::Tree
}

impl PageNode {
    /// A tree-reachable leaf.
    #[must_use]
    pub fn leaf(
        reference: impl Into<String>,
        role: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            reference: reference.into(),
            role: role.into(),
            name: name.into(),
            ..Self::default()
        }
    }

    /// The node with `reference`, anywhere in the subtree.
    #[must_use]
    pub fn find(&self, reference: &str) -> Option<&PageNode> {
        if self.reference == reference {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(reference))
    }

    /// The node with `reference`, mutably.
    pub fn find_mut(&mut self, reference: &str) -> Option<&mut PageNode> {
        if self.reference == reference {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_mut(reference))
    }

    /// Every node, depth first.
    pub fn walk(&self) -> Vec<&PageNode> {
        let mut found = vec![self];
        for child in &self.children {
            found.extend(child.walk());
        }
        found
    }

    /// The first node whose role and name match, in document order.
    #[must_use]
    pub fn locate(&self, role: &str, name: &str) -> Option<&PageNode> {
        self.walk()
            .into_iter()
            .find(|node| node.role.eq_ignore_ascii_case(role) && node.name == name)
    }
}

/// One console entry, as the browser reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsoleEntry {
    /// The level: `debug`, `info`, `warn`, `error`, ...
    pub level: String,
    /// The message, already text.
    pub text: String,
}

/// One network entry, as the browser reported it.
///
/// There is deliberately no request or response header here. A header is where
/// a cookie or a bearer token would leave the browser, and a network log is a
/// file a model reads; the method, the URL, the status and the resource type are
/// what a caller needs to understand a flow, and none of them is a credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkEntry {
    /// The request method.
    pub method: String,
    /// The URL, after redirects.
    pub url: String,
    /// The response status, or zero when no response arrived.
    pub status: u16,
    /// The resource type: `document`, `fetch`, `image`, ...
    pub resource: String,
    /// The response's media type, when there was one.
    pub mime: String,
}

/// Why a browser session could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserError {
    /// The page publishes no tree.
    NoTree {
        /// Why, in the browser's words.
        reason: String,
    },
    /// The reference the caller used is not one this session minted.
    UnknownReference {
        /// The reference.
        reference: String,
    },
    /// The browser refused the command.
    Refused {
        /// What was being done.
        doing: String,
        /// The browser's own sentence.
        reason: String,
    },
    /// The session ran and failed.
    Failed {
        /// What was being done.
        doing: String,
        /// The session's own sentence.
        reason: String,
    },
    /// The session does not carry the command.
    Unsupported {
        /// The command, as the protocol spells it.
        what: String,
    },
    /// A request the `browser.net` grant does not allow.
    ///
    /// It is its own variant because a refusal is not a failure: the adapter
    /// turns it into `permission.denied`, naming the URL and the grant, rather
    /// than a `tool.failed` sentence that would read as a broken browser.
    Denied {
        /// The URL the browser tried to reach.
        url: String,
        /// Why it is not granted: the policy's own sentence.
        reason: String,
    },
}

impl std::fmt::Display for BrowserError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BrowserError::NoTree { reason } => {
                write!(formatter, "the page publishes no tree: {reason}")
            }
            BrowserError::UnknownReference { reference } => {
                write!(
                    formatter,
                    "`{reference}` is not a reference this session minted"
                )
            }
            BrowserError::Refused { doing, reason } => {
                write!(formatter, "the browser refused {doing}: {reason}")
            }
            BrowserError::Failed { doing, reason } => write!(formatter, "{doing}: {reason}"),
            BrowserError::Unsupported { what } => {
                write!(formatter, "this session does not carry `{what}`")
            }
            BrowserError::Denied { url, reason } => {
                write!(formatter, "`{url}` is not granted: {reason}")
            }
        }
    }
}

impl std::error::Error for BrowserError {}

/// One action, after the adapter has parsed the caller's named arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction<'a> {
    /// Click the element `reference` names.
    Click {
        /// The reference.
        reference: &'a str,
    },
    /// Type `text` into the element `reference` names.
    Type {
        /// The reference.
        reference: &'a str,
        /// The text.
        text: &'a str,
    },
    /// Press one named key on whatever has focus.
    Press {
        /// The key: `Enter`, `Tab`, a single character.
        key: &'a str,
    },
}

/// One browser page, as the adapter needs it.
///
/// Every method is one `BiDi` round trip in the live tier and one recorded
/// exchange in the gate. Nothing here waits on a clock: [`BrowserSession::wait`]
/// is the browser's own event loop, and a session with no event source refuses
/// rather than polling.
pub trait BrowserSession: Send + Sync {
    /// What this session drives, and which target it answers for.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the browser cannot be asked.
    fn info(&self) -> Result<BrowserInfo, BrowserError>;

    /// Install the network guard, before any page loads.
    ///
    /// The grant is `policy`: every request the browser makes - the document,
    /// its subresources and every redirect hop - is intercepted before it
    /// leaves, continued when its URL is granted and failed by name when it is
    /// not. A session that cannot install the intercept is not a browser
    /// target, because a check on the requested document alone is an answer
    /// boundary rather than a network boundary.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the browser will not intercept.
    fn guard_network(&self, policy: &NetworkPolicy) -> Result<(), BrowserError>;

    /// Load `url`, and report what the browser did with it.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the navigation fails.
    fn navigate(&self, url: &str) -> Result<Navigation, BrowserError>;

    /// The URL the session is showing now.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the page cannot be asked.
    fn current_url(&self) -> Result<String, BrowserError>;

    /// The page's tree, redacted by role.
    ///
    /// # Errors
    ///
    /// [`BrowserError::NoTree`] when the page publishes none, and the session's
    /// own refusal when the read fails.
    fn tree(&self) -> Result<PageNode, BrowserError>;

    /// Deliver one action.
    ///
    /// # Errors
    ///
    /// [`BrowserError::UnknownReference`] when the reference is stale, and the
    /// session's own refusal when the action cannot be delivered.
    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError>;

    /// The page's DOM, with password values stripped.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the document cannot be read.
    fn dom(&self) -> Result<String, BrowserError>;

    /// A picture of the viewport.
    ///
    /// # Errors
    ///
    /// The session's own refusal when the capture fails.
    fn screenshot(&self) -> Result<Vec<u8>, BrowserError>;

    /// Wait on the browser's own event source for `predicate`.
    ///
    /// # Redaction
    ///
    /// The comparison runs against a redacted tree, and a DOM comparison runs
    /// against the DOM after password values are stripped. A predicate is caller
    /// input, so a predicate compared against a raw page answers whether a
    /// guessed password is on screen - an oracle - and a wait on a secret is a
    /// wait that never holds.
    ///
    /// # Errors
    ///
    /// [`BrowserError::Unsupported`] for a predicate this session cannot
    /// evaluate, and the session's own refusal when the wait fails.
    fn wait(&self, on: PredicateOn, expect: &str, deadline_ms: u64) -> Result<bool, BrowserError>;
}

/// The Chromium extras: the full accessibility tree, the console and the network.
///
/// It is a companion rather than a second session on purpose. A browser that
/// speaks only `BiDi` still answers every protocol verb; this trait adds the three
/// observations `BiDi` does not standardise, and an adapter without it declares
/// them absent instead of returning an empty log that reads as "nothing
/// happened".
pub trait CdpExtras: Send + Sync {
    /// The full accessibility tree, with references the session can act on.
    ///
    /// # Errors
    ///
    /// The extras' own refusal when the tree cannot be read.
    fn ax_tree(&self) -> Result<PageNode, BrowserError>;

    /// The console entries since the last read.
    ///
    /// # Errors
    ///
    /// The extras' own refusal when the log cannot be read.
    fn console(&self) -> Result<Vec<ConsoleEntry>, BrowserError>;

    /// The network entries since the last read.
    ///
    /// # Errors
    ///
    /// The extras' own refusal when the log cannot be read.
    fn network(&self) -> Result<Vec<NetworkEntry>, BrowserError>;

    /// Deliver one action to an `ax:` reference from [`Self::ax_tree`].
    ///
    /// The full AX tree's references are Chromium's backend node ids, not the
    /// page tree's references, so an action on one is delivered over CDP. The
    /// adapter chooses this route by the reference's prefix; the answer still
    /// names one action and one postcondition.
    ///
    /// # Errors
    ///
    /// [`BrowserError::UnknownReference`] when the reference is stale, and the
    /// extras' own refusal when the action cannot be delivered.
    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError>;

    /// Install the extras' half of the network guard.
    ///
    /// The page's boundary is the `BiDi` intercept; this is the belt the
    /// Chromium connection carries for the requests its own commands can
    /// trigger. A CDP block list cannot express "every host not in this list",
    /// so the implementation blocks what the list can express and leaves the
    /// host decision to [`BrowserSession::guard_network`].
    ///
    /// # Errors
    ///
    /// The extras' own refusal when the domain will not take the block list.
    fn guard_network(&self, policy: &NetworkPolicy) -> Result<(), BrowserError>;
}

/// One answer to a request the browser blocked for the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardAnswer {
    /// The URL is granted: let the request continue.
    Continue {
        /// The request id the remote end minted.
        request: String,
    },
    /// The URL is not granted: fail the request, and say why.
    Fail {
        /// The request id.
        request: String,
        /// The URL that was refused.
        url: String,
        /// The policy's own sentence.
        reason: String,
    },
}

impl GuardAnswer {
    /// The request id this answer is for.
    #[must_use]
    pub fn request(&self) -> &str {
        match self {
            GuardAnswer::Continue { request } | GuardAnswer::Fail { request, .. } => request,
        }
    }
}

/// The command that answers one blocked request, in `BiDi`'s words.
#[must_use]
pub fn guard_command(answer: &GuardAnswer) -> (&'static str, Value) {
    match answer {
        GuardAnswer::Continue { request } => (
            "network.continueRequest",
            serde_json::json!({"request": request}),
        ),
        GuardAnswer::Fail { request, .. } => (
            "network.failRequest",
            serde_json::json!({"request": request}),
        ),
    }
}

/// The `browser.net` guard, applied to every request a page makes.
///
/// A `BiDi` `network.addIntercept` blocks each request before it leaves the
/// browser; this type is the decision that answers it. It lives below the
/// adapter because only the transport can answer a blocked request while the
/// command that caused it is still pending - the browser holds the request
/// until it hears continue or fail, and a session that waited for the command
/// to return first would wait for a page that is waiting for it.
///
/// The decision is the workspace's [`NetworkPolicy`] and nothing else: a
/// request whose URL the policy grants is continued, and one it refuses is
/// failed and remembered so the command that caused it can name the URL. The
/// set of answered ids makes the two callers - the live transport reading
/// inline and the session draining after a command - agree without answering a
/// request twice.
pub struct NetworkGuard {
    policy: NetworkPolicy,
    answered: Mutex<BTreeSet<String>>,
    refusals: Mutex<Vec<NetRefusal>>,
}

impl NetworkGuard {
    /// A guard over `policy`.
    #[must_use]
    pub fn new(policy: NetworkPolicy) -> Self {
        Self {
            policy,
            answered: Mutex::new(BTreeSet::new()),
            refusals: Mutex::new(Vec::new()),
        }
    }

    /// The grant this guard applies.
    #[must_use]
    pub fn policy(&self) -> &NetworkPolicy {
        &self.policy
    }

    /// The answer for one blocked request, or `None` when it already has one.
    ///
    /// A refused URL is remembered here, once; [`NetworkGuard::take_refusals`]
    /// is what turns it into the command's `BrowserError::Denied`.
    pub fn decide(&self, request: &str, url: &str) -> Option<GuardAnswer> {
        if !lock(&self.answered).insert(request.to_owned()) {
            return None;
        }
        match self.policy.check(url) {
            Ok(_) => Some(GuardAnswer::Continue {
                request: request.to_owned(),
            }),
            Err(refusal) => {
                let reason = refusal.reason.clone();
                lock(&self.refusals).push(refusal);
                Some(GuardAnswer::Fail {
                    request: request.to_owned(),
                    url: url.to_owned(),
                    reason,
                })
            }
        }
    }

    /// The refusals answered since the last call, in the order they arrived.
    #[must_use]
    pub fn take_refusals(&self) -> Vec<NetRefusal> {
        std::mem::take(&mut *lock(&self.refusals))
    }
}

/// The request id and URL of a blocked `BiDi` request, when `event` is one.
///
/// `BiDi` spells the request id as the `request` member of the request data
/// and marks a request the client must answer with `isBlocked`. An event that
/// is not a blocked request is not the guard's business.
#[must_use]
pub fn blocked_bidi_request(event: &Value) -> Option<(String, String)> {
    if event.get("method").and_then(Value::as_str) != Some("network.beforeRequestSent") {
        return None;
    }
    let params = event.get("params")?;
    if !params
        .get("isBlocked")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let request = params.get("request")?;
    let id = request.get("request").and_then(Value::as_str)?;
    let url = request.get("url").and_then(Value::as_str)?;
    Some((id.to_owned(), url.to_owned()))
}

/// The transport a `BiDi` client speaks over: one command, one answer.
///
/// It is a trait so the live WebSocket and a scripted test transport are the
/// same code path above it. `call` returns the result member of the `BiDi`
/// response with the matching id; `events` drains every event the remote end
/// sent while the response was awaited, which is how the log and network
/// observations are collected without a second reader.
pub trait Transport: Send + Sync {
    /// Send one `BiDi` command, and return its `result` object.
    ///
    /// # Errors
    ///
    /// [`TransportError`] when the socket fails or the remote end answers with
    /// a `BiDi` error.
    fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, TransportError>;

    /// Drain the events received since the last call.
    fn events(&self) -> Vec<serde_json::Value>;

    /// Install the guard the transport consults while a command is pending.
    ///
    /// A blocked request waits for the client, so a transport that read events
    /// only after the command returned would leave it waiting and the command
    /// would never return. The live WebSocket transport answers the guard
    /// inline; a scripted transport may store the guard and let the session
    /// answer at the command boundary, which is the same decision one step
    /// later.
    fn install_network_guard(&self, guard: Arc<NetworkGuard>);
}

/// Why a transport could not carry a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The socket failed.
    Closed {
        /// The operating system's or the parser's own words.
        reason: String,
    },
    /// The remote end answered with a `BiDi` error.
    Remote {
        /// `BiDi`'s error code.
        code: String,
        /// `BiDi`'s own sentence.
        message: String,
    },
    /// The response was not the shape `BiDi` defines.
    Malformed {
        /// What was wrong.
        reason: String,
    },
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Closed { reason } => {
                write!(formatter, "the transport closed: {reason}")
            }
            TransportError::Remote { code, message } => {
                write!(formatter, "the remote end refused ({code}): {message}")
            }
            TransportError::Malformed { reason } => {
                write!(formatter, "the answer is not a BiDi response: {reason}")
            }
        }
    }
}

impl std::error::Error for TransportError {}

/// The guard's lock, recovering from a poisoned lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Strip the value of every password input in a DOM string.
///
/// The browser-side read does this in the page; this function is the same rule
/// for a recorded DOM, so the cassette and the live session cannot disagree
/// about what a DOM observation may carry. It is deliberately a scanner rather
/// than an HTML parser: the attribute it rewrites is a quoted `value` on a tag
/// whose `type` is `password`, and a parser dependency for one rewrite would be
/// a second way to read the same document.
#[must_use]
pub fn redact_password_values(dom: &str) -> String {
    let mut output = String::with_capacity(dom.len());
    let mut rest = dom;
    while let Some(start) = rest.find('<') {
        output.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let tag = &rest[start..=start + end];
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("<input") && lower.contains("type=\"password\"") {
            output.push_str(&strip_value_attribute(tag));
        } else {
            output.push_str(tag);
        }
        rest = &rest[start + end + 1..];
    }
    output.push_str(rest);
    output
}

/// One tag with its `value` attribute replaced, when it has one.
fn strip_value_attribute(tag: &str) -> String {
    let mut remaining = tag.to_owned();
    if let Some(at) = remaining.to_ascii_lowercase().find(" value=\"") {
        let after = at + " value=\"".len();
        if let Some(close) = remaining[after..].find('"') {
            remaining.replace_range(at..=after + close, " value=\"<redacted>\"");
        }
    }
    remaining
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_request_is_answered_once_however_many_readers_ask()
    -> Result<(), Box<dyn std::error::Error>> {
        // The live transport answers a blocked request inline, and the same
        // event is also buffered for the session's drain, so both readers ask
        // the guard about one request. Without the `answered` set the browser
        // is told to continue and to fail the same request, which it refuses.
        // Deleting the insert-and-return-None reds this test.
        let guard = NetworkGuard::new(NetworkPolicy::new(["127.0.0.1:8080"])?);
        match guard.decide("req-1", "http://evil.test/x") {
            Some(GuardAnswer::Fail { request, .. }) => assert_eq!(request, "req-1"),
            other => panic!("a request outside the grant was not failed: {other:?}"),
        }
        assert!(
            guard.decide("req-1", "http://evil.test/x").is_none(),
            "the request was answered a second time"
        );
        assert_eq!(
            guard.take_refusals().len(),
            1,
            "the refusal was remembered twice, so the command names it twice"
        );
        // A different request still gets its own answer.
        match guard.decide("req-2", "http://127.0.0.1:8080/page") {
            Some(GuardAnswer::Continue { request }) => assert_eq!(request, "req-2"),
            other => panic!("a granted request was not continued: {other:?}"),
        }
        Ok(())
    }
}
