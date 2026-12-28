//! A recorded browser session, so the adapter's flow replays with no browser.
//!
//! The offline gate has no browser, no display and no network, so a test that
//! needs one is a test that runs nowhere. A [`BrowserCassette`] is a recording
//! of what a local page answered - its tree, its DOM, the actions the flow
//! delivered and the effects they had - and [`CassetteSession`] replays it
//! through the same [`BrowserSession`] the live `BiDi` client implements.
//!
//! # The format is one JSON document a human reads in a diff
//!
//! ```json
//! {
//!   "version": 1,
//!   "browser": {"target": "browser", "name": "chromium", ...},
//!   "page": {"url": "http://127.0.0.1:8080/form", "dom": "...", "tree": {...}},
//!   "downloads": ["http://127.0.0.1:8080/download"],
//!   "actions": [{"action": "type", "reference": "r3", "text": "ada",
//!                "effect": {"set_value": {"reference": "r3", "text": "ada"}}}],
//!   "console": [...], "network": [...], "screenshot": "89504e47"
//! }
//! ```
//!
//! # Three properties, the same three `automata-testkit`'s HTTP cassette argues for
//!
//! - **A miss is an error, never an empty answer.** An action the recording
//!   does not hold fails, because a cassette that quietly answered `Ok` would
//!   turn a drifted recording into a passing test.
//! - **An unconsumed action is drift too.** [`CassetteSession::finish`] fails
//!   when a recorded action was never asked for, so a recording cannot grow a
//!   stale line and keep passing.
//! - **An effect is data, not code.** The recording says what changed; the
//!   adapter's postcondition then reads the changed tree, which is what makes
//!   the postcondition a check rather than a replay of the recording's opinion.
//!
//! # The committed fixture holds no credential
//!
//! A password node is recorded with its role and the placeholder, never its
//! value, and the DOM carries none either. The redaction is the adapter's, and
//! a unit test in `session.rs` proves it on a raw input; a committed file that
//! carried the secret would make the fixture a leak that every clone keeps.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use automata_proto::app::{PredicateOn, REDACTED, is_secret_role};
use serde::{Deserialize, Serialize};

use crate::browser::policy::NetworkPolicy;
use crate::browser::session::{
    BrowserError, BrowserInfo, BrowserSession, CdpExtras, ConsoleEntry, Navigation, NetworkEntry,
    PageNode, SessionAction, redact_password_values,
};

/// The cassette format this build reads.
pub const CASSETTE_VERSION: u32 = 1;

/// Why a cassette could not be read, or replayed faithfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CassetteError {
    /// The document is not the JSON this format is.
    Parse {
        /// The parser's own words.
        reason: String,
    },
    /// The document names a version this build cannot read.
    Version {
        /// The version it named.
        found: u32,
        /// The version this build speaks.
        supported: u32,
    },
    /// An action the recording does not hold.
    Missing {
        /// The action.
        action: String,
        /// The reference or key it named.
        subject: String,
    },
    /// An action nobody asked for.
    Unconsumed {
        /// The action.
        action: String,
        /// The reference or key it named.
        subject: String,
    },
    /// A hex string in the recording is not hex.
    BadBytes {
        /// Why.
        reason: String,
    },
}

impl fmt::Display for CassetteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CassetteError::Parse { reason } => {
                write!(formatter, "the browser cassette is not readable: {reason}")
            }
            CassetteError::Version { found, supported } => write!(
                formatter,
                "browser cassette version {found} is not readable here: this build speaks {supported}"
            ),
            CassetteError::Missing { action, subject } => write!(
                formatter,
                "the cassette holds no `{action}` for `{subject}`: the recording has drifted"
            ),
            CassetteError::Unconsumed { action, subject } => write!(
                formatter,
                "the cassette holds `{action}` for `{subject}`, which the run never asked for"
            ),
            CassetteError::BadBytes { reason } => {
                write!(formatter, "`{reason}` is not a hex string")
            }
        }
    }
}

impl std::error::Error for CassetteError {}

/// What one recorded action changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    /// The element's value became this text.
    SetValue {
        /// The element.
        reference: String,
        /// The value.
        text: String,
    },
    /// The element gained this state.
    AddState {
        /// The element.
        reference: String,
        /// The state.
        state: String,
    },
    /// The page navigated.
    Navigate {
        /// The URL it settled on.
        url: String,
    },
    /// Nothing the recording names changed.
    Nothing,
}

/// One recorded action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedAction {
    /// The action: `click`, `type`, `press`, `navigate`.
    pub action: String,
    /// The reference a click or a type named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The text a type wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The key a press named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The URL a navigate named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// What the action changed.
    pub effect: Effect,
}

impl RecordedAction {
    /// The subject a refusal names: the reference, the key or the URL.
    fn subject(&self) -> String {
        self.reference
            .clone()
            .or_else(|| self.key.clone())
            .or_else(|| self.url.clone())
            .unwrap_or_default()
    }
}

/// One recorded page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedPage {
    /// The URL the page was loaded from.
    pub url: String,
    /// The DOM, with no password value in it.
    pub dom: String,
    /// The page tree.
    pub tree: PageNode,
}

/// A recorded browser session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserCassette {
    /// The format version.
    pub version: u32,
    /// The browser that answered.
    pub browser: BrowserInfo,
    /// The page it was showing.
    pub page: RecordedPage,
    /// URLs that would have downloaded a file.
    #[serde(default)]
    pub downloads: Vec<String>,
    /// The actions the flow delivered.
    #[serde(default)]
    pub actions: Vec<RecordedAction>,
    /// The console entries the page produced.
    #[serde(default)]
    pub console: Vec<ConsoleEntry>,
    /// The network entries the page produced.
    #[serde(default)]
    pub network: Vec<NetworkEntry>,
    /// The screenshot bytes, as hex.
    #[serde(default)]
    pub screenshot: String,
}

impl BrowserCassette {
    /// Parse a cassette document.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Parse`] when the document is not this format, and
    /// [`CassetteError::Version`] when it names a version this build cannot read.
    pub fn parse(text: &str) -> Result<Self, CassetteError> {
        let cassette: Self = serde_json::from_str(text).map_err(|error| CassetteError::Parse {
            reason: error.to_string(),
        })?;
        if cassette.version != CASSETTE_VERSION {
            return Err(CassetteError::Version {
                found: cassette.version,
                supported: CASSETTE_VERSION,
            });
        }
        Ok(cassette)
    }

    /// Read one from a file.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Parse`] naming the path when it cannot be read, and the
    /// refusals of [`BrowserCassette::parse`].
    pub fn read(path: &std::path::Path) -> Result<Self, CassetteError> {
        let text = std::fs::read_to_string(path).map_err(|error| CassetteError::Parse {
            reason: format!("{}: {error}", path.display()),
        })?;
        Self::parse(&text)
    }
}

/// The replay state: which actions were consumed.
#[derive(Default)]
struct Replay {
    consumed: BTreeSet<usize>,
}

/// A [`BrowserSession`] that replays a cassette.
pub struct CassetteSession {
    cassette: BrowserCassette,
    tree: Mutex<PageNode>,
    url: Mutex<String>,
    replay: Mutex<Replay>,
    screenshot: Vec<u8>,
}

impl CassetteSession {
    /// A session replaying `cassette`.
    ///
    /// # Errors
    ///
    /// [`CassetteError::BadBytes`] when the recorded screenshot is not hex.
    pub fn new(cassette: BrowserCassette) -> Result<Self, CassetteError> {
        let screenshot =
            decode_hex(&cassette.screenshot).ok_or_else(|| CassetteError::BadBytes {
                reason: cassette.screenshot.clone(),
            })?;
        let tree = cassette.page.tree.clone();
        let url = cassette.page.url.clone();
        Ok(Self {
            cassette,
            tree: Mutex::new(tree),
            url: Mutex::new(url),
            replay: Mutex::new(Replay::default()),
            screenshot,
        })
    }

    /// Read a cassette from `path` and replay it.
    ///
    /// # Errors
    ///
    /// The refusals of [`BrowserCassette::read`] and [`CassetteSession::new`].
    pub fn read(path: &std::path::Path) -> Result<Self, CassetteError> {
        Self::new(BrowserCassette::read(path)?)
    }

    /// Fail when the run did not ask for everything the recording holds.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Unconsumed`] naming the first action nobody asked for.
    pub fn finish(&self) -> Result<(), CassetteError> {
        let replay = lock(&self.replay);
        for (index, action) in self.cassette.actions.iter().enumerate() {
            if !replay.consumed.contains(&index) {
                return Err(CassetteError::Unconsumed {
                    action: action.action.clone(),
                    subject: action.subject(),
                });
            }
        }
        Ok(())
    }

    /// The action at `index`, after checking it is the one asked for.
    fn take(
        &self,
        action: &str,
        matches: impl Fn(&RecordedAction) -> bool,
    ) -> Result<Effect, BrowserError> {
        let index = self
            .cassette
            .actions
            .iter()
            .position(|recorded| recorded.action == action && matches(recorded))
            .ok_or_else(|| BrowserError::Refused {
                doing: String::from(action),
                reason: format!("the cassette holds no `{action}` for that subject"),
            })?;
        let first = {
            let mut replay = lock(&self.replay);
            replay.consumed.insert(index)
        };
        if !first {
            return Err(BrowserError::Refused {
                doing: String::from(action),
                reason: format!("`{action}` on that subject was already replayed once"),
            });
        }
        Ok(self.cassette.actions[index].effect.clone())
    }

    /// Apply one effect to the replay's page.
    fn apply(&self, effect: &Effect) {
        match effect {
            Effect::SetValue { reference, text } => {
                if let Some(node) = lock(&self.tree).find_mut(reference) {
                    node.value = Some(text.clone());
                }
            }
            Effect::AddState { reference, state } => {
                if let Some(node) = lock(&self.tree).find_mut(reference)
                    && !node.states.contains(state)
                {
                    node.states.push(state.clone());
                }
            }
            Effect::Navigate { url } => {
                lock(&self.url).clone_from(url);
            }
            Effect::Nothing => {}
        }
    }
}

impl BrowserSession for CassetteSession {
    fn info(&self) -> Result<BrowserInfo, BrowserError> {
        Ok(self.cassette.browser.clone())
    }

    /// A recording replays a page, not a network.
    ///
    /// There is no live request for a `BiDi` intercept to hold, so the guard
    /// is the adapter's top-level check and the recorded redirect's final URL;
    /// the fake-transport test in `bidi` proves the live session's intercept.
    /// It still has to accept the policy: a session that could not be guarded
    /// would be one the adapter must not register.
    fn guard_network(&self, _policy: &NetworkPolicy) -> Result<(), BrowserError> {
        Ok(())
    }

    fn navigate(&self, url: &str) -> Result<Navigation, BrowserError> {
        if self
            .cassette
            .downloads
            .iter()
            .any(|download| download == url)
        {
            return Ok(Navigation::Download {
                url: url.to_owned(),
            });
        }
        let effect = self.take("navigate", |recorded| recorded.url.as_deref() == Some(url))?;
        self.apply(&effect);
        let final_url = match effect {
            Effect::Navigate { url } => url,
            _ => url.to_owned(),
        };
        Ok(Navigation::Document { url: final_url })
    }

    fn current_url(&self) -> Result<String, BrowserError> {
        Ok(lock(&self.url).clone())
    }

    fn tree(&self) -> Result<PageNode, BrowserError> {
        Ok(lock(&self.tree).clone())
    }

    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError> {
        match action {
            SessionAction::Click { reference } => {
                let effect = self.take("click", |recorded| {
                    recorded.reference.as_deref() == Some(*reference)
                })?;
                self.apply(&effect);
            }
            SessionAction::Type { reference, text } => {
                let effect = self.take("type", |recorded| {
                    recorded.reference.as_deref() == Some(*reference)
                        && recorded.text.as_deref() == Some(*text)
                })?;
                self.apply(&effect);
            }
            SessionAction::Press { key } => {
                let effect =
                    self.take("press", |recorded| recorded.key.as_deref() == Some(*key))?;
                self.apply(&effect);
            }
        }
        Ok(())
    }

    fn dom(&self) -> Result<String, BrowserError> {
        Ok(redact_password_values(&self.cassette.page.dom))
    }

    fn screenshot(&self) -> Result<Vec<u8>, BrowserError> {
        Ok(self.screenshot.clone())
    }

    fn wait(&self, on: PredicateOn, expect: &str, _deadline_ms: u64) -> Result<bool, BrowserError> {
        match on {
            PredicateOn::Tree => {
                let mut tree = lock(&self.tree).clone();
                redact_tree(&mut tree);
                let text = serde_json::to_string(&tree).unwrap_or_default();
                Ok(text.contains(expect))
            }
            PredicateOn::Dom => {
                Ok(redact_password_values(&self.cassette.page.dom).contains(expect))
            }
            PredicateOn::Value | PredicateOn::Digest => Err(BrowserError::Unsupported {
                what: format!("wait_for on a {}", on.as_str()),
            }),
        }
    }
}

impl CdpExtras for CassetteSession {
    fn ax_tree(&self) -> Result<PageNode, BrowserError> {
        Ok(lock(&self.tree).clone())
    }

    fn console(&self) -> Result<Vec<ConsoleEntry>, BrowserError> {
        Ok(self.cassette.console.clone())
    }

    fn network(&self) -> Result<Vec<NetworkEntry>, BrowserError> {
        Ok(self.cassette.network.clone())
    }

    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError> {
        // The recorded page has no separate AX references; the tree is both.
        <Self as BrowserSession>::act(self, action)
    }

    fn guard_network(&self, _policy: &NetworkPolicy) -> Result<(), BrowserError> {
        // The extras are the same recorded session; there is no CDP connection
        // to block on. See `BrowserSession for CassetteSession`.
        Ok(())
    }
}

/// Redact a page tree in place, for a predicate comparison.
fn redact_tree(node: &mut PageNode) {
    if is_secret_role(&node.role) {
        REDACTED.clone_into(&mut node.name);
        if node.value.is_some() {
            node.value = Some(REDACTED.to_owned());
        }
    }
    for child in &mut node.children {
        redact_tree(child);
    }
}

/// The replay's guard, recovering from a poisoned lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Decode a hex string, or nothing when it is not hex.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let raw = text.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let pair = std::str::from_utf8(&raw[index..index + 2]).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
        index += 2;
    }
    Some(bytes)
}

/// A cassette's channels, for a test that reads one without a page.
#[must_use]
pub fn channels(cassette: &BrowserCassette) -> BTreeMap<String, usize> {
    BTreeMap::from([
        (String::from("console"), cassette.console.len()),
        (String::from("network"), cassette.network.len()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"{
      "version": 1,
      "browser": {"target": "browser", "name": "chromium", "version": "141", "webdriver": "bidi"},
      "page": {
        "url": "http://127.0.0.1:8080/form",
        "dom": "<html><body><input type=\"password\"></body></html>",
        "tree": {"reference": "r1", "role": "RootWebArea", "name": "Form",
          "children": [
            {"reference": "r2", "role": "text entry", "name": "Name", "value": "0"},
            {"reference": "r3", "role": "push button", "name": "Submit"}
          ]}
      },
      "downloads": ["http://127.0.0.1:8080/download"],
      "actions": [
        {"action": "type", "reference": "r2", "text": "ada",
         "effect": {"set_value": {"reference": "r2", "text": "ada"}}},
        {"action": "click", "reference": "r3",
         "effect": {"add_state": {"reference": "r3", "state": "pressed"}}}
      ],
      "console": [{"level": "info", "text": "loaded"}],
      "network": [{"method": "GET", "url": "http://127.0.0.1:8080/form",
                   "status": 200, "resource": "Document", "mime": "text/html"}],
      "screenshot": "89504e470d0a1a0a"
    }"#;

    fn session() -> Result<CassetteSession, CassetteError> {
        CassetteSession::new(BrowserCassette::parse(DOCUMENT)?)
    }

    #[test]
    fn an_action_the_recording_holds_changes_the_tree() -> Result<(), CassetteError> {
        let session = session()?;
        let before = session.tree().map_err(|error| CassetteError::Parse {
            reason: error.to_string(),
        })?;
        assert_eq!(before.children[0].value.as_deref(), Some("0"));
        BrowserSession::act(
            &session,
            &SessionAction::Type {
                reference: "r2",
                text: "ada",
            },
        )
        .map_err(|error| CassetteError::Parse {
            reason: error.to_string(),
        })?;
        let after = session.tree().map_err(|error| CassetteError::Parse {
            reason: error.to_string(),
        })?;
        assert_eq!(after.children[0].value.as_deref(), Some("ada"));
        assert!(session.finish().is_err(), "one action is still unconsumed");
        Ok(())
    }

    #[test]
    fn a_miss_is_an_error_and_never_an_empty_answer() -> Result<(), CassetteError> {
        let session = session()?;
        let error = BrowserSession::act(&session, &SessionAction::Click { reference: "r9" });
        assert!(
            matches!(error, Err(BrowserError::Refused { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_record_nobody_asked_for_is_drift() -> Result<(), CassetteError> {
        let session = session()?;
        BrowserSession::act(
            &session,
            &SessionAction::Type {
                reference: "r2",
                text: "ada",
            },
        )
        .map_err(|error| CassetteError::Parse {
            reason: error.to_string(),
        })?;
        let error = session.finish();
        assert!(
            matches!(error, Err(CassetteError::Unconsumed { ref action, .. }) if action == "click"),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_cassette_from_another_version_is_refused_naming_both() {
        let document = DOCUMENT.replace("\"version\": 1", "\"version\": 2");
        let error = BrowserCassette::parse(&document);
        assert!(
            matches!(
                error,
                Err(CassetteError::Version {
                    found: 2,
                    supported: 1
                })
            ),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_recorded_download_is_a_download_not_a_document() -> Result<(), CassetteError> {
        let session = session()?;
        let navigation = session
            .navigate("http://127.0.0.1:8080/download")
            .map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        assert!(matches!(navigation, Navigation::Download { .. }));
        Ok(())
    }

    #[test]
    fn a_wait_on_a_secret_never_holds() -> Result<(), CassetteError> {
        let document = DOCUMENT.replace(
            "\"role\": \"text entry\", \"name\": \"Name\", \"value\": \"0\"",
            "\"role\": \"password text\", \"name\": \"hunter2\", \"value\": \"hunter2\"",
        );
        let session = CassetteSession::new(BrowserCassette::parse(&document)?)?;
        let held = session
            .wait(PredicateOn::Tree, "hunter2", 50)
            .map_err(|error| CassetteError::Parse {
                reason: error.to_string(),
            })?;
        assert!(!held, "a wait on a password value answered true");
        Ok(())
    }
}
