//! The `WebDriver` `BiDi` client: the transport, built from `BiDi`'s own commands.
//!
//! This module is why the browser adapter is not a second protocol. A page is
//! driven with the W3C standard's messages - `session.new`,
//! `browser.setDownloadBehavior`, `browsingContext.navigate`,
//! `script.evaluate`, `input.performActions`,
//! `browsingContext.captureScreenshot` - over the [`Transport`] seam, and the
//! adapter above it never sees a CDP shape. The Chromium extras are
//! [`crate::replen_app::browser::cdp`]'s, and they are optional.
//!
//! # The page tree is computed in the page, once
//!
//! `BiDi` has no accessibility-tree module yet. So the tree is one `script.evaluate`
//! that walks the document, mints a reference per element in a page-side map,
//! and returns the role/name/value/state shape the protocol needs. Browser-side
//! evaluation is what makes the reference an element rather than a coordinate:
//! `act` looks the reference up in the same map and never computes a screen
//! point itself.
//!
//! # No client-side loop
//!
//! [`BidiSession::wait`] is one `script.evaluate` of a Promise that observes
//! mutations and settles on the browser's own event loop, with the deadline as
//! a `setTimeout` that settles it false. There is no poll interval in this
//! crate and no `sleep`: a wait that polled would be a `sleep` with a predicate
//! on it, which the repository forbids in code and in commands.
//!
//! # What `BiDi` does not standardise
//!
//! The full accessibility tree, the console log and the network log are not
//! part of the mandatory `BiDi` set in this build's target. They are
//! [`crate::replen_app::browser::session::CdpExtras`]'s, and a session without them declares fewer observations
//! rather than returning an empty log.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::replen_proto::app::PredicateOn;
use serde_json::{Value, json};

use crate::replen_app::browser::policy::NetworkPolicy;
use crate::replen_app::browser::session::redact_password_values;
use crate::replen_app::browser::session::{
    BrowserError, BrowserInfo, BrowserSession, ConsoleEntry, Navigation, NetworkEntry,
    NetworkGuard, PageNode, SessionAction, Transport, TransportError, blocked_bidi_request,
    guard_command,
};

/// The events a session subscribes to at start-up.
pub const SUBSCRIBED_EVENTS: &[&str] = &[
    "log.entryAdded",
    "network.beforeRequestSent",
    "network.responseCompleted",
    "browsingContext.downloadWillBegin",
];

/// The JS that builds the page tree, shared by `tree` and `wait`.
///
/// It mints `r1`, `r2`, ... in a page-side map so a reference survives between
/// two reads and an action never has to recompute a point. A canvas and an
/// out-of-process frame are marked with their [`Reach`] so the adapter knows to
/// fall back rather than returning an empty subtree.
const TREE_JS: &str = r"
(() => {
  const refs = (window.__replenRefs = window.__replenRefs || new Map());
  refs.clear();
  let next = 0;
  const roles = {
    A: 'link', BUTTON: 'push button', TEXTAREA: 'text entry', SELECT: 'combo box',
    IMG: 'image', CANVAS: 'canvas', IFRAME: 'iframe', H1: 'heading', H2: 'heading',
    H3: 'heading', H4: 'heading', H5: 'heading', H6: 'heading', P: 'paragraph',
    UL: 'list', OL: 'list', LI: 'list item', TABLE: 'table', TR: 'row', TD: 'cell',
    TH: 'column header', NAV: 'navigation', MAIN: 'main', FORM: 'form', LABEL: 'label',
    DIALOG: 'dialog', HEADER: 'banner', FOOTER: 'contentinfo'
  };
  const roleOf = (el) => {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit;
    if (el.tagName === 'INPUT') {
      const type = (el.type || 'text').toLowerCase();
      if (type === 'password') return 'password text';
      if (type === 'checkbox') return 'check box';
      if (type === 'radio') return 'radio button';
      if (type === 'submit' || type === 'button') return 'push button';
      return 'text entry';
    }
    return roles[el.tagName] || el.tagName.toLowerCase();
  };
  const nameOf = (el) => {
    const labelled = el.getAttribute('aria-label') || el.getAttribute('alt')
      || el.getAttribute('placeholder') || el.getAttribute('title');
    if (labelled) return labelled.trim().slice(0, 200);
    if (el.tagName === 'INPUT' && (el.type === 'submit' || el.type === 'button')) {
      return (el.value || '').slice(0, 200);
    }
    const text = (el.childElementCount === 0 ? el.textContent : '') || '';
    return text.trim().replace(/\s+/g, ' ').slice(0, 200);
  };
  const statesOf = (el) => {
    const states = [];
    if (el.disabled) states.push('disabled');
    if (el.required) states.push('required');
    if (el.readOnly) states.push('readonly');
    if (el.checked) states.push('checked');
    if (document.activeElement === el) states.push('focused');
    if (el.getAttribute('aria-expanded') === 'true') states.push('expanded');
    return states;
  };
  const actionsOf = (el) => {
    const actions = [];
    if (el.tagName === 'BUTTON' || el.tagName === 'A' || el.tagName === 'INPUT') actions.push('click');
    if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') actions.push('type');
    actions.push('press');
    return actions;
  };
  const walk = (el) => {
    const reference = 'r' + (++next);
    refs.set(reference, el);
    let children = [];
    let reach = 'tree';
    if (el.tagName === 'CANVAS') {
      reach = 'canvas';
    } else if (el.tagName === 'IFRAME') {
      try {
        const doc = el.contentDocument;
        if (doc && doc.body) children = [walk(doc.body)];
        else reach = 'cross_origin_frame';
      } catch (_) {
        reach = 'cross_origin_frame';
      }
    } else {
      children = [...el.children].map(walk);
    }
    return {
      reference, role: roleOf(el), name: nameOf(el),
      value: (typeof el.value === 'string' ? el.value : null),
      states: statesOf(el), actions: actionsOf(el), reach, children
    };
  };
  return JSON.stringify(walk(document.body));
})()
";

/// The JS that returns the DOM with password values stripped.
const DOM_JS: &str = r#"
(() => {
  const clone = document.documentElement.cloneNode(true);
  clone.querySelectorAll('input[type="password"]').forEach((input) => {
    input.setAttribute('value', '<redacted>');
  });
  return clone.outerHTML;
})()
"#;

/// The JS that waits for a predicate on a mutation observer, one round trip.
///
/// The comparison runs against a redacted page, never a raw one. A tree node
/// whose role is secret has its name and value replaced before the string is
/// built, exactly as `inspect` does; the DOM branch rewrites a password input's
/// value in a clone. Without the tree scrub a live wait for a password value
/// would answer true, which is the oracle the cassette already refuses.
const WAIT_JS: &str = r#"
(new Promise((resolve) => {
  const deadline = Date.now() + __DEADLINE__;
  const scrub = (node) => {
    if (!node || typeof node !== 'object') { return node; }
    const role = String(node.role || '').toLowerCase();
    if (role.includes('password') || role.includes('passwd') || role === 'protected text') {
      node.name = '<redacted>';
      node.value = null;
    }
    (node.children || []).forEach(scrub);
    return node;
  };
  const text = () => {
    if ('__ON__' === 'dom') {
      const clone = document.documentElement.cloneNode(true);
      clone.querySelectorAll('input[type="password"]').forEach((input) => {
        input.setAttribute('value', '<redacted>');
      });
      return clone.outerHTML;
    }
    return JSON.stringify(scrub(JSON.parse(__TREE__())));
  };
  const check = () => {
    try { return text().includes('__EXPECT__'); } catch (_) { return false; }
  };
  if (check()) { resolve(true); return; }
  const observer = new MutationObserver(() => {
    if (check()) { observer.disconnect(); resolve(true); }
  });
  observer.observe(document.documentElement, {
    subtree: true, childList: true, attributes: true, characterData: true
  });
  setTimeout(() => { observer.disconnect(); resolve(check()); }, Math.max(0, deadline - Date.now()));
}))
"#;

/// A `BiDi` session over one [`Transport`].
pub struct BidiSession {
    transport: std::sync::Arc<dyn Transport>,
    context: String,
    info: BrowserInfo,
    url: Mutex<String>,
    guard: Mutex<Option<Arc<NetworkGuard>>>,
}

#[derive(Clone, Copy)]
enum AwaitPromise {
    No,
    Yes,
}

impl BidiSession {
    /// Start a session over `transport`, for `target`.
    ///
    /// # Errors
    ///
    /// [`BrowserError::Refused`] when the browser refuses the session, and
    /// [`BrowserError::Failed`] when the transport fails.
    pub fn new(
        transport: std::sync::Arc<dyn Transport>,
        target: impl Into<String>,
    ) -> Result<Self, BrowserError> {
        let started = call(&*transport, "session.new", json!({"capabilities": {}}))?;
        let browser_name = started
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("browserName"))
            .and_then(Value::as_str)
            .unwrap_or("browser")
            .to_owned();
        let browser_version = started
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("browserVersion"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let _ = call(
            &*transport,
            "session.subscribe",
            json!({"events": SUBSCRIBED_EVENTS}),
        )?;
        // A download is a write outside the workspace, so the behavior is
        // denied before any page is asked to load. A browser that will not
        // deny it is not a target, and the refusal is the constructor's.
        let _ = call(
            &*transport,
            "browser.setDownloadBehavior",
            json!({"downloadBehavior": {"type": "denied"}}),
        )?;
        let tree = call(&*transport, "browsingContext.getTree", json!({}))?;
        let first = tree
            .get("contexts")
            .and_then(Value::as_array)
            .and_then(|contexts| contexts.first());
        let context = first
            .and_then(|context| context.get("context"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let url = first
            .and_then(|context| context.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("about:blank")
            .to_owned();
        Ok(Self {
            transport,
            context,
            info: BrowserInfo {
                target: target.into(),
                name: browser_name,
                version: browser_version,
                webdriver: String::from("bidi"),
            },
            url: Mutex::new(url),
            guard: Mutex::new(None),
        })
    }

    /// The context this session drives.
    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    /// One script evaluation, returning the string it produced.
    fn evaluate(
        &self,
        expression: &str,
        await_promise: AwaitPromise,
    ) -> Result<String, BrowserError> {
        let result = self.command(
            "script.evaluate",
            json!({
                "expression": expression,
                "target": {"context": self.context},
                "awaitPromise": matches!(await_promise, AwaitPromise::Yes),
            }),
        )?;
        let value = result
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(text) = value.as_str() {
            return Ok(text.to_owned());
        }
        // A promise's resolved value is a `RemoteValue` whose primitive is the
        // `value`; a boolean predicate comes back as one.
        if let Some(boolean) = value.as_bool() {
            return Ok(boolean.to_string());
        }
        Ok(value.to_string())
    }

    /// The reference's element rect, as `(x, y)`.
    fn centre(&self, reference: &str) -> Result<(f64, f64), BrowserError> {
        let expression = format!(
            "(() => {{ const el = (window.__replenRefs || new Map()).get({reference:?}); \
             if (!el) return 'missing'; const r = el.getBoundingClientRect(); \
             return JSON.stringify({{x: r.left + r.width / 2, y: r.top + r.height / 2}}); }})()"
        );
        let text = self.evaluate(&expression, AwaitPromise::No)?;
        if text == "missing" {
            return Err(BrowserError::UnknownReference {
                reference: reference.to_owned(),
            });
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| BrowserError::Failed {
            doing: String::from("reading an element's box"),
            reason: error.to_string(),
        })?;
        let x = value.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = value.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        Ok((x, y))
    }

    /// Focus the reference's element.
    fn focus(&self, reference: &str) -> Result<(), BrowserError> {
        let expression = format!(
            "(() => {{ const el = (window.__replenRefs || new Map()).get({reference:?}); \
             if (!el) return 'missing'; el.focus(); return 'ok'; }})()"
        );
        let text = self.evaluate(&expression, AwaitPromise::No)?;
        if text == "missing" {
            return Err(BrowserError::UnknownReference {
                reference: reference.to_owned(),
            });
        }
        Ok(())
    }

    /// One command and the events it produced, with the guard answered first.
    ///
    /// The guard's answer outranks the command's own error: when the browser
    /// failed a command because a request was failed, the fact the caller needs
    /// is the URL that was refused, not the browser's sentence about the
    /// request it stopped.
    fn exchange(&self, method: &str, params: Value) -> Result<(Value, Vec<Value>), BrowserError> {
        let result = call(&*self.transport, method, params);
        let events = self.transport.events();
        self.answer_blocked(&events)?;
        Ok((result?, events))
    }

    /// One command's result, with the events dropped.
    fn command(&self, method: &str, params: Value) -> Result<Value, BrowserError> {
        self.exchange(method, params)
            .map(|(result, _events)| result)
    }

    /// Answer every blocked request in `events`.
    ///
    /// A granted request is continued and an unlisted one is failed. The first
    /// refusal is the command's answer: a subresource the workspace did not
    /// grant means the page is not whole, and the caller learns the URL rather
    /// than a browser-defined error code.
    fn answer_blocked(&self, events: &[Value]) -> Result<(), BrowserError> {
        let Some(guard) = lock(&self.guard).clone() else {
            return Ok(());
        };
        let mut send_error = None;
        for event in events {
            let Some((request, url)) = blocked_bidi_request(event) else {
                continue;
            };
            let Some(answer) = guard.decide(&request, &url) else {
                continue;
            };
            let (method, params) = guard_command(&answer);
            if let Err(error) = call(&*self.transport, method, params)
                && send_error.is_none()
            {
                send_error = Some(error);
            }
        }
        if let Some(refusal) = guard.take_refusals().into_iter().next() {
            return Err(BrowserError::Denied {
                url: refusal.url,
                reason: refusal.reason,
            });
        }
        send_error.map_or(Ok(()), Err)
    }
}

impl BrowserSession for BidiSession {
    fn info(&self) -> Result<BrowserInfo, BrowserError> {
        Ok(self.info.clone())
    }

    fn guard_network(&self, policy: &NetworkPolicy) -> Result<(), BrowserError> {
        // No `urlPatterns`: an intercept with no patterns covers every
        // request. The policy decides each one; a pattern list would only
        // cover the URLs it named, which is the wrong half of the grant.
        call(
            &*self.transport,
            "network.addIntercept",
            json!({"phases": ["beforeRequestSent"]}),
        )?;
        let guard = Arc::new(NetworkGuard::new(policy.clone()));
        self.transport.install_network_guard(Arc::clone(&guard));
        *lock(&self.guard) = Some(guard);
        Ok(())
    }

    fn navigate(&self, url: &str) -> Result<Navigation, BrowserError> {
        let (result, events) = self.exchange(
            "browsingContext.navigate",
            json!({"context": self.context, "url": url, "wait": "complete"}),
        )?;
        if let Some(download) = events.iter().find(|event| {
            event.get("method").and_then(Value::as_str) == Some("browsingContext.downloadWillBegin")
        }) {
            let url = download
                .get("params")
                .and_then(|params| params.get("url"))
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_owned();
            return Ok(Navigation::Download { url });
        }
        let final_url = result
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(url)
            .to_owned();
        lock(&self.url).clone_from(&final_url);
        Ok(Navigation::Document { url: final_url })
    }

    fn current_url(&self) -> Result<String, BrowserError> {
        let tree = self.command("browsingContext.getTree", json!({"root": self.context}))?;
        let url = tree
            .get("contexts")
            .and_then(Value::as_array)
            .and_then(|contexts| contexts.first())
            .and_then(|context| context.get("url"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(url.unwrap_or_else(|| lock(&self.url).clone()))
    }

    fn tree(&self) -> Result<PageNode, BrowserError> {
        let text = self.evaluate(TREE_JS, AwaitPromise::No)?;
        serde_json::from_str::<PageNode>(&text).map_err(|error| BrowserError::Failed {
            doing: String::from("reading the page tree"),
            reason: format!("the page tree is not the recorded shape: {error}"),
        })
    }

    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError> {
        match action {
            SessionAction::Click { reference } => {
                let (x, y) = self.centre(reference)?;
                self.command(
                    "input.performActions",
                    json!({
                        "context": self.context,
                        "actions": [{
                            "type": "pointer",
                            "id": "replen-mouse",
                            "parameters": {"pointerType": "mouse"},
                            "actions": [
                                {"type": "pointerMove", "x": x, "y": y, "origin": "viewport"},
                                {"type": "pointerDown", "button": 0},
                                {"type": "pointerUp", "button": 0},
                            ],
                        }],
                    }),
                )?;
            }
            SessionAction::Type { reference, text } => {
                self.focus(reference)?;
                let mut actions = Vec::new();
                for character in text.chars() {
                    let mut value = [0_u8; 4];
                    actions.push(
                        json!({"type": "keyDown", "value": character.encode_utf8(&mut value)}),
                    );
                    actions
                        .push(json!({"type": "keyUp", "value": character.encode_utf8(&mut value)}));
                }
                if actions.is_empty() {
                    return Ok(());
                }
                self.command(
                    "input.performActions",
                    json!({
                        "context": self.context,
                        "actions": [{"type": "key", "id": "replen-keyboard", "actions": actions}],
                    }),
                )?;
            }
            SessionAction::Press { key } => {
                let value = key_value(key);
                self.command(
                    "input.performActions",
                    json!({
                        "context": self.context,
                        "actions": [{
                            "type": "key",
                            "id": "replen-keyboard",
                            "actions": [
                                {"type": "keyDown", "value": value},
                                {"type": "keyUp", "value": value},
                            ],
                        }],
                    }),
                )?;
            }
        }
        Ok(())
    }

    fn dom(&self) -> Result<String, BrowserError> {
        let dom = self.evaluate(DOM_JS, AwaitPromise::No)?;
        Ok(redact_password_values(&dom))
    }

    fn screenshot(&self) -> Result<Vec<u8>, BrowserError> {
        let result = self.command(
            "browsingContext.captureScreenshot",
            json!({"context": self.context, "origin": "viewport"}),
        )?;
        let data =
            result
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| BrowserError::Failed {
                    doing: String::from("capturing the viewport"),
                    reason: String::from("the capture carries no `data` member"),
                })?;
        base64_decode(data).ok_or_else(|| BrowserError::Failed {
            doing: String::from("capturing the viewport"),
            reason: String::from("the capture is not base64"),
        })
    }

    fn wait(&self, on: PredicateOn, expect: &str, deadline_ms: u64) -> Result<bool, BrowserError> {
        let on = on.as_str();
        if on != "tree" && on != "dom" {
            return Err(BrowserError::Unsupported {
                what: format!("wait_for on a {on}"),
            });
        }
        let expression = WAIT_JS
            .replace("__DEADLINE__", &deadline_ms.to_string())
            .replace("__ON__", on)
            .replace("__TREE__", &format!("(() => {TREE_JS})"))
            .replace("__EXPECT__", &escape_js(expect));
        let answer = self.evaluate(&expression, AwaitPromise::Yes)?;
        Ok(answer == "true")
    }
}

/// One `BiDi` command, with the transport's error mapped to the session's.
fn call(transport: &dyn Transport, method: &str, params: Value) -> Result<Value, BrowserError> {
    transport.call(method, params).map_err(|error| match error {
        TransportError::Remote { code, message } => BrowserError::Refused {
            doing: method.to_owned(),
            reason: format!("{code}: {message}"),
        },
        TransportError::Closed { reason } | TransportError::Malformed { reason } => {
            BrowserError::Failed {
                doing: method.to_owned(),
                reason,
            }
        }
    })
}

/// The `WebDriver` key value for a named key.
#[must_use]
pub fn key_value(key: &str) -> String {
    match key {
        "Enter" => String::from("\u{e007}"),
        "Tab" => String::from("\u{e004}"),
        "Escape" => String::from("\u{e00c}"),
        "Backspace" => String::from("\u{e003}"),
        "Delete" => String::from("\u{e017}"),
        "ArrowUp" => String::from("\u{e013}"),
        "ArrowDown" => String::from("\u{e015}"),
        "ArrowLeft" => String::from("\u{e012}"),
        "ArrowRight" => String::from("\u{e014}"),
        "Home" => String::from("\u{e011}"),
        "End" => String::from("\u{e010}"),
        "Space" => String::from(" "),
        other => other.to_owned(),
    }
}

/// Escape a string for one JS single-quoted literal.
fn escape_js(text: &str) -> String {
    text.chars()
        .flat_map(|character| match character {
            '\\' => vec!['\\', '\\'],
            '\'' => vec!['\\', '\''],
            '\n' => vec!['\\', 'n'],
            '\r' => vec!['\\', 'r'],
            '\u{2028}' | '\u{2029}' => vec![' '],
            other => vec![other],
        })
        .collect()
}

/// A base64 decoder, for the screenshot's data URL payload.
///
/// It is here rather than in a dependency because the only base64 this tree
/// decodes is a browser's screenshot, and a crate for it would be a fifth
/// implementation of six lines.
#[must_use]
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    const fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'=')
        .collect();
    let mut output = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut accumulator = 0_u32;
        for (index, byte) in chunk.iter().enumerate() {
            accumulator |= u32::from(value(*byte)?) << (18 - index * 6);
        }
        let count = chunk.len();
        if count >= 2 {
            output.push(u8::try_from((accumulator >> 16) & 0xff).ok()?);
        }
        if count >= 3 {
            output.push(u8::try_from((accumulator >> 8) & 0xff).ok()?);
        }
        if count == 4 {
            output.push(u8::try_from(accumulator & 0xff).ok()?);
        }
    }
    Some(output)
}

/// The session's URL lock, recovering from a poisoned lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The console entries in the events the transport has buffered.
///
/// It is public because the CDP adapter and a test both read the same shape,
/// and because an event log is data rather than a command.
#[must_use]
pub fn console_events(events: &[Value]) -> Vec<ConsoleEntry> {
    let mut entries = Vec::new();
    for event in events {
        if event.get("method").and_then(Value::as_str) != Some("log.entryAdded") {
            continue;
        }
        let Some(params) = event.get("params") else {
            continue;
        };
        let level = params
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("info")
            .to_owned();
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        entries.push(ConsoleEntry { level, text });
    }
    entries
}

/// The network entries in the events the transport has buffered.
#[must_use]
pub fn network_events(events: &[Value]) -> Vec<NetworkEntry> {
    let mut entries = Vec::new();
    for event in events {
        let method = event
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(params) = event.get("params") else {
            continue;
        };
        if method == "network.beforeRequestSent" {
            let request = params.get("request");
            entries.push(NetworkEntry {
                method: request
                    .and_then(|request| request.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_owned(),
                url: request
                    .and_then(|request| request.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                status: 0,
                resource: String::new(),
                mime: String::new(),
            });
        } else if method == "network.responseCompleted" {
            let response = params.get("response");
            entries.push(NetworkEntry {
                method: String::new(),
                url: response
                    .and_then(|response| response.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                status: response
                    .and_then(|response| response.get("status"))
                    .and_then(Value::as_u64)
                    .and_then(|status| u16::try_from(status).ok())
                    .unwrap_or(0),
                resource: params
                    .get("initiator")
                    .and_then(|initiator| initiator.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                mime: response
                    .and_then(|response| response.get("mimeType"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::WORKSPACE_MARKER;

    #[test]
    fn base64_decodes_the_capture_payload() {
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64_decode("aGVsbG8"), Some(b"hello".to_vec()));
        assert_eq!(base64_decode("////"), Some(vec![0xff, 0xff, 0xff]));
        assert_eq!(base64_decode("!!"), None);
    }

    #[test]
    fn the_key_table_covers_the_keys_a_flow_uses() {
        assert_eq!(key_value("Enter"), "\u{e007}");
        assert_eq!(key_value("Tab"), "\u{e004}");
        assert_eq!(key_value("a"), "a");
    }

    #[test]
    fn a_predicate_is_escaped_into_one_js_literal() {
        assert_eq!(escape_js("it's"), "it\\'s");
        assert_eq!(escape_js("a\\b"), "a\\\\b");
        assert_eq!(escape_js("a\nb"), "a\\nb");
    }

    #[test]
    fn the_event_readers_report_the_bidi_shapes() {
        let events = vec![
            json!({"method": "log.entryAdded", "params": {"level": "error", "text": "boom"}}),
            json!({"method": "network.beforeRequestSent",
                   "params": {"request": {"method": "GET", "url": "http://127.0.0.1:8080/"}}}),
            json!({"method": "network.responseCompleted",
                   "params": {"response": {"url": "http://127.0.0.1:8080/", "status": 200,
                                            "mimeType": "text/html"}}}),
        ];
        let console = console_events(&events);
        assert_eq!(console.len(), 1);
        assert_eq!(console[0].level, "error");
        let network = network_events(&events);
        assert_eq!(network.len(), 2);
        assert_eq!(network[1].status, 200);
    }

    #[test]
    fn only_a_blocked_request_is_the_guards_business() {
        // The mutation this test exists to catch: deleting the `isBlocked`
        // check makes the guard answer every `beforeRequestSent` event. The
        // browser only holds a request it marked blocked, so an answer to any
        // other event is an error at the remote end, and the guard would be
        // sending continue or fail for traffic nobody asked it about.
        assert_eq!(
            blocked_bidi_request(&json!({
                "method": "network.beforeRequestSent",
                "params": {
                    "isBlocked": true,
                    "request": {"request": "req-1", "url": "http://127.0.0.1:8080/"},
                },
            })),
            Some((
                String::from("req-1"),
                String::from("http://127.0.0.1:8080/")
            ))
        );
        assert_eq!(
            blocked_bidi_request(&json!({
                "method": "network.beforeRequestSent",
                "params": {
                    "request": {"request": "req-2", "url": "http://127.0.0.1:8080/"},
                },
            })),
            None,
            "a request the browser did not hold was taken for one to answer"
        );
        assert_eq!(
            blocked_bidi_request(&json!({"method": "log.entryAdded", "params": {}})),
            None
        );
    }

    #[test]
    fn the_password_redaction_in_a_dom_is_the_sessions_not_the_adapters() {
        let dom = r#"<html><body><input type="password" value="hunter2"><input type="text" value="ok"></body></html>"#;
        let redacted = redact_password_values(dom);
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(redacted.contains("<redacted>"), "{redacted}");
        assert!(
            redacted.contains("value=\"ok\""),
            "a plain field is not secret: {redacted}"
        );
    }
    /// A transport that records every command and answers the session's
    /// start-up calls.
    #[derive(Default)]
    struct RecordingTransport {
        calls: Mutex<Vec<Value>>,
    }

    impl Transport for RecordingTransport {
        fn call(&self, method: &str, params: Value) -> Result<Value, TransportError> {
            lock(&self.calls).push(json!({"method": method, "params": params}));
            Ok(match method {
                "session.new" => {
                    json!({"capabilities": {"browserName": "chromium", "browserVersion": "141"}})
                }
                "browsingContext.getTree" => {
                    json!({"contexts": [{"context": "ctx", "url": "about:blank"}]})
                }
                _ => json!({}),
            })
        }

        fn events(&self) -> Vec<Value> {
            Vec::new()
        }

        fn install_network_guard(&self, _guard: Arc<NetworkGuard>) {}
    }

    /// A transport whose browser will not deny downloads.
    struct RefusingTransport;

    impl Transport for RefusingTransport {
        fn call(&self, method: &str, _params: Value) -> Result<Value, TransportError> {
            if method == "browser.setDownloadBehavior" {
                return Err(TransportError::Remote {
                    code: String::from("unsupported operation"),
                    message: String::from("this browser does not deny downloads"),
                });
            }
            Ok(match method {
                "session.new" => {
                    json!({"capabilities": {"browserName": "firefox", "browserVersion": "130"}})
                }
                "browsingContext.getTree" => {
                    json!({"contexts": [{"context": "ctx", "url": "about:blank"}]})
                }
                _ => json!({}),
            })
        }

        fn events(&self) -> Vec<Value> {
            Vec::new()
        }

        fn install_network_guard(&self, _guard: Arc<NetworkGuard>) {}
    }

    #[test]
    fn a_session_denies_downloads_before_it_returns() -> Result<(), Box<dyn std::error::Error>> {
        let transport = std::sync::Arc::new(RecordingTransport::default());
        let session = BidiSession::new(
            std::sync::Arc::clone(&transport) as std::sync::Arc<dyn Transport>,
            "browser",
        )?;
        assert_eq!(session.context(), "ctx");
        let calls = lock(&transport.calls);
        let denied = calls
            .iter()
            .find(|call| {
                call.get("method").and_then(Value::as_str) == Some("browser.setDownloadBehavior")
            })
            .ok_or("the session never denied downloads")?;
        assert_eq!(
            denied.get("params"),
            Some(&json!({"downloadBehavior": {"type": "denied"}}))
        );
        drop(calls);
        Ok(())
    }

    #[test]
    fn a_browser_that_will_not_deny_downloads_is_refused() {
        let session = BidiSession::new(std::sync::Arc::new(RefusingTransport), "browser");
        assert!(
            matches!(
                &session,
                Err(BrowserError::Refused { doing, .. })
                    if doing == "browser.setDownloadBehavior"
            ),
            "a browser that will not deny downloads was accepted"
        );
    }

    /// What the granted page does after its document request.
    #[derive(Clone, Copy)]
    enum PageReach {
        /// The document loads, and the page requests this subresource.
        Subresource(&'static str),
        /// The document loads, then redirects to this URL.
        Redirect(&'static str),
        /// The document loads, this request is held, and the navigation fails.
        ///
        /// A browser reports the command's own error when a request it is
        /// waiting on is failed, so the caller needs the URL the guard refused
        /// rather than the browser's sentence about the request it stopped.
        Held(&'static str),
        /// The document loads with nothing beyond it.
        Clean,
    }

    /// A transport that models a browser with network interception installed.
    ///
    /// It delivers the blocked events a real browser would deliver only when
    /// `network.addIntercept` was asked for. Without the install there is no
    /// intercept, the page reaches its subresource or its redirect, and the
    /// test sees a navigation that should have been refused - which is what
    /// makes the install load-bearing rather than a line the test asserts.
    struct InterceptTransport {
        calls: Mutex<Vec<Value>>,
        pending: Mutex<Vec<Value>>,
        intercept: Mutex<bool>,
        installed: Mutex<Option<Arc<NetworkGuard>>>,
        reach: PageReach,
        failing_answer: Option<&'static str>,
    }

    impl InterceptTransport {
        fn new(reach: PageReach) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                pending: Mutex::new(Vec::new()),
                intercept: Mutex::new(false),
                installed: Mutex::new(None),
                reach,
                failing_answer: None,
            }
        }

        /// A transport whose browser refuses to carry `method`, the command
        /// that answers a blocked request.
        fn refusing_to_answer(mut self, method: &'static str) -> Self {
            self.failing_answer = Some(method);
            self
        }

        /// The guard the session handed to the transport, if it did.
        fn installed(&self) -> Option<Arc<NetworkGuard>> {
            lock(&self.installed).clone()
        }

        /// The blocked event a browser sends for one request.
        fn blocked(request: &str, url: &str) -> Value {
            json!({
                "method": "network.beforeRequestSent",
                "params": {
                    "context": "ctx",
                    "isBlocked": true,
                    "redirectCount": 0,
                    "request": {"request": request, "url": url, "method": "GET"},
                },
            })
        }
    }

    impl Transport for InterceptTransport {
        fn call(&self, method: &str, params: Value) -> Result<Value, TransportError> {
            lock(&self.calls).push(json!({"method": method, "params": params}));
            match method {
                "session.new" => Ok(
                    json!({"capabilities": {"browserName": "chromium", "browserVersion": "141"}}),
                ),
                "browsingContext.getTree" => {
                    Ok(json!({"contexts": [{"context": "ctx", "url": "about:blank"}]}))
                }
                "network.addIntercept" => {
                    *lock(&self.intercept) = true;
                    Ok(json!({"intercept": "i1"}))
                }
                "browsingContext.navigate" => {
                    let requested = params
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if *lock(&self.intercept) {
                        lock(&self.pending).push(Self::blocked("req-doc", &requested));
                        match self.reach {
                            PageReach::Subresource(url) => {
                                lock(&self.pending).push(Self::blocked("req-sub", url));
                            }
                            PageReach::Redirect(url) => {
                                lock(&self.pending).push(Self::blocked("req-redirect", url));
                                return Ok(json!({"url": url}));
                            }
                            PageReach::Held(url) => {
                                lock(&self.pending).push(Self::blocked("req-held", url));
                                return Err(TransportError::Remote {
                                    code: String::from("unknown error"),
                                    message: String::from("navigation was aborted"),
                                });
                            }
                            PageReach::Clean => {}
                        }
                    }
                    Ok(json!({"url": requested}))
                }
                "network.continueRequest" | "network.failRequest"
                    if self.failing_answer == Some(method) =>
                {
                    Err(TransportError::Closed {
                        reason: String::from("the socket died while answering the guard"),
                    })
                }
                _ => Ok(json!({})),
            }
        }

        fn events(&self) -> Vec<Value> {
            std::mem::take(&mut *lock(&self.pending))
        }

        fn install_network_guard(&self, guard: Arc<NetworkGuard>) {
            *lock(&self.installed) = Some(guard);
        }
    }

    /// A page with one password field, modelled for the wait's comparison.
    ///
    /// It cannot run the JavaScript it is sent, so it models the page and the
    /// expression together: `WAIT_JS` builds a text from the page and answers
    /// true when the expectation is in it, so the fake answers what the
    /// expectation would find once the expression's own scrub has run. The page
    /// is one `password text` node named `Passphrase` whose value is `hunter2`;
    /// the DOM branch's document carries the same value in a password input
    /// until the clone's rewrite replaces it. A name the expression replaces
    /// with `<redacted>` is not in the text, and a value it nulls is not
    /// either, so deleting a scrub line from `WAIT_JS` makes the corresponding
    /// wait answer true - which is the oracle the cassette already refuses.
    struct PasswordPageTransport;

    impl PasswordPageTransport {
        /// The password field's role.
        const ROLE: &'static str = "password text";

        /// The password field's accessible name.
        const NAME: &'static str = "Passphrase";

        /// The password field's value.
        const VALUE: &'static str = "hunter2";

        /// Whether the expression the session sent asks for `text`.
        fn asks_for(expression: &str, text: &str) -> bool {
            expression.contains(&format!("includes('{}')", escape_js(text)))
        }

        /// Whether the page, as the expression scrubs it, still holds what the
        /// expression asks for.
        ///
        /// The page has three things a predicate could name: the field's role,
        /// its name and its value. The role survives the scrub, the name and
        /// the value do not, so this is the answer `WAIT_JS` would give - and
        /// the role is what the control test reads to prove the fake can answer
        /// `true` at all.
        fn answers(expression: &str) -> bool {
            if expression.contains("'dom' === 'dom'") {
                return Self::asks_for(expression, Self::VALUE)
                    && !expression.contains("setAttribute('value', '<redacted>')");
            }
            let name = Self::asks_for(expression, Self::NAME)
                && !expression.contains("node.name = '<redacted>'");
            let value = Self::asks_for(expression, Self::VALUE)
                && !expression.contains("node.value = null");
            Self::asks_for(expression, Self::ROLE) || name || value
        }
    }

    impl Transport for PasswordPageTransport {
        fn call(&self, method: &str, params: Value) -> Result<Value, TransportError> {
            match method {
                "session.new" => {
                    Ok(json!({"capabilities": {"browserName": "firefox", "browserVersion": "130"}}))
                }
                "browsingContext.getTree" => {
                    Ok(json!({"contexts": [{"context": "ctx", "url": "about:blank"}]}))
                }
                "script.evaluate" => {
                    let expression = params
                        .get("expression")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    Ok(json!({"result": {"value": Self::answers(expression)}}))
                }
                _ => Ok(json!({})),
            }
        }

        fn events(&self) -> Vec<Value> {
            Vec::new()
        }

        fn install_network_guard(&self, _guard: Arc<NetworkGuard>) {}
    }

    /// The call positions of `method` in a recorded call log.
    fn position(calls: &[Value], method: &str) -> Option<usize> {
        calls
            .iter()
            .position(|call| call.get("method").and_then(Value::as_str) == Some(method))
    }

    #[test]
    fn a_page_subresource_outside_the_grant_is_failed_by_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let transport = Arc::new(InterceptTransport::new(PageReach::Subresource(
            "http://evil.test/track",
        )));
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        let (url, reason) = match session.navigate("http://127.0.0.1:8080/page") {
            Err(BrowserError::Denied { url, reason }) => (url, reason),
            other => panic!("a subresource escaped the grant: {other:?}"),
        };
        assert_eq!(url, "http://evil.test/track");
        assert!(reason.contains("browser.net"), "{reason}");
        assert!(reason.contains("evil.test"), "{reason}");
        let calls = lock(&transport.calls);
        let intercept = position(&calls, "network.addIntercept").ok_or("no intercept")?;
        let navigate = position(&calls, "browsingContext.navigate").ok_or("no navigation")?;
        assert!(
            intercept < navigate,
            "the intercept was installed after the first page load"
        );
        assert!(
            calls.iter().any(|call| call
                == &json!({"method": "network.continueRequest", "params": {"request": "req-doc"}})),
            "the granted document request was not continued: {calls:?}"
        );
        assert!(
            calls.iter().any(|call| call
                == &json!({"method": "network.failRequest", "params": {"request": "req-sub"}})),
            "the unlisted subresource was not failed: {calls:?}"
        );
        drop(calls);
        Ok(())
    }

    #[test]
    fn a_redirect_outside_the_grant_is_failed_before_it_is_followed()
    -> Result<(), Box<dyn std::error::Error>> {
        let transport = Arc::new(InterceptTransport::new(PageReach::Redirect(
            "http://evil.test/steal",
        )));
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        let (url, reason) = match session.navigate("http://127.0.0.1:8080/redirect") {
            Err(BrowserError::Denied { url, reason }) => (url, reason),
            other => panic!("a redirect escaped the grant: {other:?}"),
        };
        assert_eq!(url, "http://evil.test/steal");
        assert!(reason.contains("browser.net"), "{reason}");
        assert!(
            session.current_url()?.starts_with("about:blank"),
            "the session adopted the redirected URL"
        );
        let calls = lock(&transport.calls);
        assert!(
            calls.iter().any(|call| call
                == &json!({"method": "network.failRequest", "params": {"request": "req-redirect"}})),
            "the redirect request was not failed: {calls:?}"
        );
        drop(calls);
        Ok(())
    }

    #[test]
    fn a_granted_page_is_continued_and_the_intercept_covers_every_request()
    -> Result<(), Box<dyn std::error::Error>> {
        let transport = Arc::new(InterceptTransport::new(PageReach::Clean));
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        let navigation = session.navigate("http://127.0.0.1:8080/page")?;
        assert!(
            matches!(&navigation, Navigation::Document { url } if url == "http://127.0.0.1:8080/page"),
            "unexpected: {navigation:?}"
        );
        let calls = lock(&transport.calls);
        let intercept = calls
            .iter()
            .find(|call| call.get("method").and_then(Value::as_str) == Some("network.addIntercept"))
            .ok_or("no intercept")?;
        let params = intercept.get("params").ok_or("no params")?;
        assert_eq!(
            params.get("phases"),
            Some(&json!(["beforeRequestSent"])),
            "the intercept phase is not the request phase"
        );
        assert!(
            params.get("urlPatterns").is_none(),
            "an intercept with patterns covers only the URLs it names, not every request"
        );
        assert!(
            calls.iter().any(|call| call
                == &json!({"method": "network.continueRequest", "params": {"request": "req-doc"}})),
            "the granted document request was not continued: {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.get("method").and_then(Value::as_str)
                    == Some("network.failRequest")),
            "a granted page was failed: {calls:?}"
        );
        drop(calls);
        Ok(())
    }

    #[test]
    fn the_adapter_installs_the_guard_before_it_navigates() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::replen_app::adapter::{Adapter, AppError};
        use crate::replen_app::artifact::ArtifactStore;
        use crate::replen_app::browser::BrowserAdapter;
        use crate::replen_app::browser::profile::Profile;
        use crate::replen_proto::app::AppAct;
        use std::collections::BTreeMap;

        let transport = Arc::new(InterceptTransport::new(PageReach::Subresource(
            "http://evil.test/track",
        )));
        let session = Arc::new(BidiSession::new(
            Arc::clone(&transport) as Arc<dyn Transport>,
            "browser",
        )?);
        let workspace = crate::replen_testkit::TempDir::new("browser-guard")?;
        let store = ArtifactStore::new(
            workspace.path(),
            workspace.path().join(WORKSPACE_MARKER).join("out"),
        )?;
        let profile = Profile::fresh(&workspace.path().join("profiles"), "sess-guard")?;
        let adapter = BrowserAdapter::new(
            Arc::clone(&session) as Arc<dyn BrowserSession>,
            None,
            store,
            profile,
            NetworkPolicy::new(["127.0.0.1:8080"])?,
        )?;
        let mut args = BTreeMap::new();
        args.insert(
            String::from("url"),
            Value::String(String::from("http://127.0.0.1:8080/page")),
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
            }
            other => panic!("the adapter did not install the guard: {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn the_session_hands_the_guard_to_the_transport_before_a_page_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::replen_app::browser::session::GuardAnswer;

        // The mutation this test exists to catch: dropping
        // `transport.install_network_guard(..)` from `guard_network` leaves
        // every other test green, because the session's own drain answers the
        // events after the command returns. A real browser does not wait for
        // that: it holds a blocked request until it hears continue or fail, so
        // the live transport must own the guard and answer inline. The
        // websocket test proves the transport can; this proves the session
        // gives it the guard, with the workspace's grant.
        let transport = Arc::new(InterceptTransport::new(PageReach::Clean));
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        let guard = transport
            .installed()
            .ok_or("the session never handed its guard to the transport")?;
        assert_eq!(
            guard.policy().entries(),
            [String::from("127.0.0.1:8080")],
            "the transport holds a guard over another grant"
        );
        match guard.decide("req-live", "http://evil.test/x") {
            Some(GuardAnswer::Fail { request, .. }) => assert_eq!(request, "req-live"),
            other => panic!("a request outside the grant was not failed: {other:?}"),
        }
        assert_eq!(
            guard.take_refusals().len(),
            1,
            "the inline refusal was not remembered for the command to name"
        );
        Ok(())
    }

    #[test]
    fn a_live_wait_for_a_password_value_answers_false() -> Result<(), BrowserError> {
        let session = BidiSession::new(Arc::new(PasswordPageTransport), "browser")?;
        assert!(
            !session.wait(PredicateOn::Tree, PasswordPageTransport::VALUE, 50)?,
            "a live wait for a password value answered true"
        );
        Ok(())
    }

    #[test]
    fn a_live_wait_for_a_password_name_answers_false() -> Result<(), BrowserError> {
        // `WAIT_JS` scrubs a secret role's name as well as its value, and the
        // fake applies both: a name left in the text would make this wait
        // hold, which is the oracle the cassette already refuses.
        let session = BidiSession::new(Arc::new(PasswordPageTransport), "browser")?;
        assert!(
            !session.wait(PredicateOn::Tree, PasswordPageTransport::NAME, 50)?,
            "a live wait for a password field's name answered true"
        );
        Ok(())
    }

    #[test]
    fn a_live_wait_for_a_page_fact_answers_true() -> Result<(), BrowserError> {
        // The control for the three tests above. A fake that answered `false`
        // to every predicate would make them pass without modelling anything,
        // which is the defect the first cut of this fake had. The field's role
        // is a page fact no scrub removes, so the same session must answer
        // `true` for it: the two directions together say the fake reads the
        // expression rather than the test's expectation.
        let session = BidiSession::new(Arc::new(PasswordPageTransport), "browser")?;
        assert!(
            session.wait(PredicateOn::Tree, PasswordPageTransport::ROLE, 50)?,
            "a wait for a page fact answered false, so the fake proves nothing"
        );
        Ok(())
    }

    #[test]
    fn a_live_dom_wait_for_a_password_value_answers_false() -> Result<(), BrowserError> {
        // The DOM branch rewrites a password input's value in a clone before it
        // serialises, and the fake applies that rewrite: without it the raw
        // value is in the text and the wait holds.
        let session = BidiSession::new(Arc::new(PasswordPageTransport), "browser")?;
        assert!(
            !session.wait(PredicateOn::Dom, PasswordPageTransport::VALUE, 50)?,
            "a live DOM wait for a password value answered true"
        );
        Ok(())
    }

    #[test]
    fn a_refused_request_outranks_the_browsers_own_error() -> Result<(), Box<dyn std::error::Error>>
    {
        // The mutation this test exists to catch: `exchange` taking the
        // command's result before it drains the events leaves every other test
        // green, because nothing else fails a command while a blocked request
        // is pending. The caller needs the URL the guard refused, not the
        // browser's sentence about the request it stopped.
        let transport = Arc::new(InterceptTransport::new(PageReach::Held(
            "http://evil.test/held",
        )));
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        let (url, reason) = match session.navigate("http://127.0.0.1:8080/page") {
            Err(BrowserError::Denied { url, reason }) => (url, reason),
            other => panic!("the browser's own error outranked the guard's answer: {other:?}"),
        };
        assert_eq!(url, "http://evil.test/held");
        assert!(reason.contains("browser.net"), "{reason}");
        Ok(())
    }

    #[test]
    fn a_guard_answer_the_browser_will_not_take_is_surfaced()
    -> Result<(), Box<dyn std::error::Error>> {
        // The mutation this test exists to catch: `send_error.map_or(Ok(()), Err)`
        // replaced by `let _ = send_error; Ok(())` leaves every other test
        // green, because no transport fails a guard answer. A granted request
        // the browser will not continue is a page that never loads, so
        // reporting it as a completed navigation is a lie about the page.
        //
        // The failing command is `network.continueRequest`, not
        // `network.failRequest`: a failed request is always a refusal, and
        // `answer_blocked` reports the refusal first, so the only reachable
        // `send_error` is the answer to a granted request.
        let transport = Arc::new(
            InterceptTransport::new(PageReach::Clean).refusing_to_answer("network.continueRequest"),
        );
        let session = BidiSession::new(Arc::clone(&transport) as Arc<dyn Transport>, "browser")?;
        session.guard_network(&NetworkPolicy::new(["127.0.0.1:8080"])?)?;
        match session.navigate("http://127.0.0.1:8080/page") {
            Err(BrowserError::Failed { doing, reason }) => {
                assert_eq!(doing, "network.continueRequest");
                assert!(reason.contains("socket died"), "{reason}");
            }
            other => panic!("a dropped guard answer was reported as a navigation: {other:?}"),
        }
        Ok(())
    }
}
