//! The Chromium extras: the full AX tree, the console and the network.
//!
//! This is not a second session. A browser is driven by [`crate::replen_app::browser::session::BrowserSession`]
//! over `BiDi`; these three commands are deeper than the standard implements, so
//! they live here behind [`CdpExtras`] and a browser without them still answers
//! every protocol verb. The adapter declares `console` and `network` only when
//! this companion is attached, and it refuses them by name when it is not - an
//! empty log would read as "nothing happened", which is a different fact from
//! "this browser does not tell me".
//!
//! # Why the AX tree can be acted on
//!
//! The full accessibility tree is richer than the page tree `BiDi` exposes, and
//! its references are Chromium's `backendDOMNodeId`, spelled `ax:<id>`. An
//! action on one of those references is delivered through CDP's own input
//! commands ([`CdpExtras::act`]), so a caller that read the AX tree can click a
//! node it names. The adapter chooses the route by the reference's prefix and
//! still reports one `AppActed`; the route is an implementation detail, not a
//! second protocol.
//!
//! # No header leaves the browser
//!
//! The network log carries method, URL, status, resource type and media type.
//! It deliberately carries no request or response header: a header is where a
//! cookie or a bearer token would leave, and a network observation is a value a
//! model reads.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::replen_app::browser::policy::NetworkPolicy;
use crate::replen_app::browser::session::{
    BrowserError, CdpExtras, ConsoleEntry, NetworkEntry, PageNode, Reach, SessionAction, Transport,
    TransportError,
};

/// A Chrome `DevTools` Protocol client, over the same [`Transport`] shape `BiDi` uses.
pub struct CdpClient {
    transport: Arc<dyn Transport>,
}

impl CdpClient {
    /// Attach to a page target and enable the four domains the extras read.
    ///
    /// # Errors
    ///
    /// [`BrowserError::Refused`] when the page or the browser refuses a domain,
    /// and [`BrowserError::Failed`] when the transport fails.
    pub fn new(transport: Arc<dyn Transport>) -> Result<Self, BrowserError> {
        for domain in [
            "Accessibility.enable",
            "Runtime.enable",
            "Log.enable",
            "Network.enable",
            "Page.enable",
        ] {
            call(&*transport, domain, json!({}))?;
        }
        Ok(Self { transport })
    }

    /// Resolve a reference to a DOM object id.
    fn object(&self, reference: &str) -> Result<String, BrowserError> {
        let backend = backend_id(reference)?;
        let resolved = call(
            &*self.transport,
            "DOM.resolveNode",
            json!({"backendNodeId": backend}),
        )?;
        resolved
            .get("object")
            .and_then(|object| object.get("objectId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| BrowserError::UnknownReference {
                reference: reference.to_owned(),
            })
    }

    /// The element's centre, from CDP's box model.
    fn centre(&self, reference: &str) -> Result<(f64, f64), BrowserError> {
        let backend = backend_id(reference)?;
        let model = call(
            &*self.transport,
            "DOM.getBoxModel",
            json!({"backendNodeId": backend}),
        )?;
        let quad = model
            .get("model")
            .and_then(|model| model.get("content"))
            .and_then(Value::as_array)
            .ok_or_else(|| BrowserError::Failed {
                doing: String::from("reading a node's box"),
                reason: String::from("the node has no box model"),
            })?;
        let xs: Vec<f64> = quad.iter().step_by(2).filter_map(Value::as_f64).collect();
        let ys: Vec<f64> = quad
            .iter()
            .skip(1)
            .step_by(2)
            .filter_map(Value::as_f64)
            .collect();
        if xs.len() < 4 || ys.len() < 4 {
            return Err(BrowserError::Failed {
                doing: String::from("reading a node's box"),
                reason: String::from("the box model is not four points"),
            });
        }
        Ok((f64::midpoint(xs[0], xs[2]), f64::midpoint(ys[0], ys[2])))
    }
}

impl CdpExtras for CdpClient {
    fn ax_tree(&self) -> Result<PageNode, BrowserError> {
        let result = call(&*self.transport, "Accessibility.getFullAXTree", json!({}))?;
        let nodes = result
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| BrowserError::NoTree {
                reason: String::from("Accessibility.getFullAXTree answered no nodes"),
            })?;
        let parsed: Vec<AxNode> = nodes.iter().map(AxNode::parse).collect();
        build_ax_tree(&parsed)
    }

    fn console(&self) -> Result<Vec<ConsoleEntry>, BrowserError> {
        console_events(&self.transport.events())
    }

    fn network(&self) -> Result<Vec<NetworkEntry>, BrowserError> {
        network_events(&self.transport.events())
    }

    fn act(&self, action: &SessionAction<'_>) -> Result<(), BrowserError> {
        match action {
            SessionAction::Click { reference } => {
                let (x, y) = self.centre(reference)?;
                call(
                    &*self.transport,
                    "Input.dispatchMouseEvent",
                    json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
                )?;
                call(
                    &*self.transport,
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1}),
                )?;
            }
            SessionAction::Type { reference, text } => {
                let object = self.object(reference)?;
                call(
                    &*self.transport,
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId": object,
                        "functionDeclaration": "function(){ this.focus(); }",
                    }),
                )?;
                call(&*self.transport, "Input.insertText", json!({"text": text}))?;
            }
            SessionAction::Press { key } => {
                let (key, code, virtual_key) = key_event(key);
                call(
                    &*self.transport,
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": virtual_key}),
                )?;
                call(
                    &*self.transport,
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": virtual_key}),
                )?;
            }
        }
        Ok(())
    }

    fn guard_network(&self, policy: &NetworkPolicy) -> Result<(), BrowserError> {
        call(
            &*self.transport,
            "Network.setBlockedURLs",
            json!({"urls": blocked_patterns(policy)}),
        )?;
        Ok(())
    }
}

/// The URL patterns CDP's block list can express for `policy`.
///
/// `Network.setBlockedURLs` blocks the URLs it names; it cannot spell "every
/// host not in this list". The host boundary is the `BiDi` intercept on the
/// session; this is the extras' belt, so it blocks the schemes the policy
/// refuses before it compares a host at all, and the whole universe when the
/// workspace grants nothing. A block list is not an allowlist, and pretending
/// otherwise would be the answer-boundary mistake in a second place.
fn blocked_patterns(policy: &NetworkPolicy) -> Vec<String> {
    if policy.entries().is_empty() {
        return vec![String::from("*")];
    }
    ["file://*", "ftp://*", "ws://*", "wss://*"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// The backend node id at the front of an `ax:` reference.
fn backend_id(reference: &str) -> Result<i64, BrowserError> {
    reference
        .strip_prefix("ax:")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| BrowserError::UnknownReference {
            reference: reference.to_owned(),
        })
}

/// One AX node, as `Accessibility.getFullAXTree` spells it.
#[derive(Debug, Clone, Default)]
struct AxNode {
    node_id: String,
    ignored: bool,
    role: String,
    name: String,
    value: Option<String>,
    states: Vec<String>,
    children: Vec<String>,
    backend: Option<i64>,
}

impl AxNode {
    /// Parse one entry; a malformed entry is an empty node rather than a panic.
    fn parse(value: &Value) -> Self {
        let text = |member: &str| {
            value
                .get(member)
                .and_then(|member| member.get("value"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut states = Vec::new();
        if let Some(properties) = value.get("properties").and_then(Value::as_array) {
            for property in properties {
                let Some(name) = property.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let held = property
                    .get("value")
                    .and_then(|value| value.get("value"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if held {
                    states.push(name.to_owned());
                }
            }
        }
        Self {
            node_id: value
                .get("nodeId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            ignored: value
                .get("ignored")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            role: text("role"),
            name: text("name"),
            value: value
                .get("value")
                .and_then(|value| value.get("value"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            states,
            children: value.get("childIds").and_then(Value::as_array).map_or_else(
                Vec::new,
                |ids| {
                    ids.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                },
            ),
            backend: value.get("backendDOMNodeId").and_then(Value::as_i64),
        }
    }
}

/// Build the protocol's tree from CDP's flat node list.
fn build_ax_tree(nodes: &[AxNode]) -> Result<PageNode, BrowserError> {
    if nodes.is_empty() {
        return Err(BrowserError::NoTree {
            reason: String::from("the browser published no accessibility nodes"),
        });
    }
    let children: std::collections::BTreeSet<&str> = nodes
        .iter()
        .flat_map(|node| node.children.iter().map(String::as_str))
        .collect();
    let root = nodes
        .iter()
        .find(|node| !node.ignored && !children.contains(node.node_id.as_str()))
        .or_else(|| nodes.first())
        .ok_or_else(|| BrowserError::NoTree {
            reason: String::from("the accessibility tree has no root"),
        })?;
    let mut built = convert_ax(root, nodes);
    built.reference = String::from("ax:root");
    Ok(built)
}

/// Convert one AX node and its children, splicing ignored nodes through.
fn convert_ax(node: &AxNode, all: &[AxNode]) -> PageNode {
    let mut children = Vec::new();
    for child in &node.children {
        if let Some(child) = all.iter().find(|candidate| candidate.node_id == *child) {
            if child.ignored {
                children.extend(convert_ax(child, all).children);
            } else {
                children.push(convert_ax(child, all));
            }
        }
    }
    let role = node.role.to_ascii_lowercase();
    let reach = if role == "canvas" {
        Reach::Canvas
    } else if (role == "iframe" || role == "iframenode") && children.is_empty() {
        Reach::CrossOriginFrame
    } else {
        Reach::Tree
    };
    PageNode {
        reference: node
            .backend
            .map_or_else(|| format!("ax:{}", node.node_id), |id| format!("ax:{id}")),
        role: node.role.clone(),
        name: node.name.clone(),
        value: node.value.clone(),
        states: node.states.clone(),
        actions: actions_for(&role),
        reach,
        children,
    }
}

/// The actions an AX role offers.
fn actions_for(role: &str) -> Vec<String> {
    let mut actions = vec![String::from("press")];
    if role.contains("button") || role.contains("link") || role.contains("checkbox") {
        actions.push(String::from("click"));
    }
    if role.contains("textbox") || role.contains("text field") || role.contains("searchbox") {
        actions.push(String::from("type"));
    }
    actions.sort();
    actions
}

/// The key, code and virtual key code for a named key.
fn key_event(key: &str) -> (&str, &str, u32) {
    match key {
        "Enter" => ("Enter", "Enter", 13),
        "Tab" => ("Tab", "Tab", 9),
        "Escape" => ("Escape", "Escape", 27),
        "Backspace" => ("Backspace", "Backspace", 8),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39),
        other => (other, other, 0),
    }
}

/// One CDP command, with the transport's error mapped to the session's.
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

/// The console entries in the events the transport has buffered.
fn console_events(events: &[Value]) -> Result<Vec<ConsoleEntry>, BrowserError> {
    let mut entries = Vec::new();
    for event in events {
        if event.get("method").and_then(Value::as_str) != Some("Runtime.consoleAPICalled") {
            continue;
        }
        let Some(params) = event.get("params") else {
            continue;
        };
        let level = params
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("info")
            .to_owned();
        let text = params
            .get("args")
            .and_then(Value::as_array)
            .map_or_else(String::new, |args| {
                args.iter()
                    .map(|arg| {
                        arg.get("value")
                            .map(|value| match value {
                                Value::String(text) => text.clone(),
                                other => other.to_string(),
                            })
                            .or_else(|| {
                                arg.get("description")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_default()
                    })
                    .collect::<Vec<String>>()
                    .join(" ")
            });
        entries.push(ConsoleEntry { level, text });
    }
    Ok(entries)
}

/// The network entries in the events the transport has buffered.
fn network_events(events: &[Value]) -> Result<Vec<NetworkEntry>, BrowserError> {
    let mut entries = Vec::new();
    for event in events {
        let method = event
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(params) = event.get("params") else {
            continue;
        };
        match method {
            "Network.requestWillBeSent" => {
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
                    resource: params
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    mime: String::new(),
                });
            }
            "Network.responseReceived" => {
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
                        .get("type")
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
            _ => {}
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A transport that records the commands it is sent and answers nothing.
    #[derive(Default)]
    struct RecordingTransport {
        calls: Mutex<Vec<Value>>,
    }

    impl Transport for RecordingTransport {
        fn call(&self, method: &str, params: Value) -> Result<Value, TransportError> {
            self.calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(json!({"method": method, "params": params}));
            Ok(json!({}))
        }

        fn events(&self) -> Vec<Value> {
            Vec::new()
        }

        fn install_network_guard(
            &self,
            _guard: Arc<crate::replen_app::browser::session::NetworkGuard>,
        ) {
        }
    }

    #[test]
    fn the_extras_block_the_schemes_the_policy_never_grants() -> Result<(), BrowserError> {
        let transport = Arc::new(RecordingTransport::default());
        let client = CdpClient::new(Arc::clone(&transport) as Arc<dyn Transport>)?;
        let Ok(policy) = NetworkPolicy::new(["127.0.0.1:8080"]) else {
            panic!("the rule is valid");
        };
        client.guard_network(&policy)?;
        {
            let calls = transport
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let position = |method: &str| {
                calls
                    .iter()
                    .position(|call| call.get("method").and_then(Value::as_str) == Some(method))
            };
            let enabled = position("Network.enable").ok_or_else(|| BrowserError::Failed {
                doing: String::from("reading the recording"),
                reason: String::from("Network.enable was never sent"),
            })?;
            let blocked =
                position("Network.setBlockedURLs").ok_or_else(|| BrowserError::Failed {
                    doing: String::from("reading the recording"),
                    reason: String::from("Network.setBlockedURLs was never sent"),
                })?;
            assert!(
                enabled < blocked,
                "the block list was installed before the Network domain"
            );
            assert_eq!(
                calls[blocked].get("params"),
                Some(&json!({"urls": ["file://*", "ftp://*", "ws://*", "wss://*"]}))
            );
        }
        // With no grant, the block list is the whole universe: the extras can
        // express deny-all even though they cannot express a host allowlist.
        client.guard_network(&NetworkPolicy::deny_all())?;
        let calls = transport
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            calls.last().and_then(|call| call.get("params")),
            Some(&json!({"urls": ["*"]}))
        );
        Ok(())
    }

    #[test]
    fn the_flat_ax_list_becomes_one_tree_and_ignored_nodes_are_spliced() -> Result<(), BrowserError>
    {
        let nodes = vec![
            AxNode {
                node_id: String::from("1"),
                role: String::from("RootWebArea"),
                name: String::from("Fixture"),
                children: vec![String::from("2"), String::from("3")],
                backend: Some(1),
                ..AxNode::default()
            },
            AxNode {
                node_id: String::from("2"),
                ignored: true,
                children: vec![String::from("4")],
                ..AxNode::default()
            },
            AxNode {
                node_id: String::from("3"),
                role: String::from("button"),
                name: String::from("OK"),
                backend: Some(3),
                ..AxNode::default()
            },
            AxNode {
                node_id: String::from("4"),
                role: String::from("textbox"),
                name: String::from("Amount"),
                value: Some(String::from("7")),
                backend: Some(4),
                ..AxNode::default()
            },
        ];
        let tree = build_ax_tree(&nodes)?;
        assert_eq!(tree.reference, "ax:root");
        let children = &tree.children;
        assert_eq!(children.len(), 2, "the ignored node was spliced through");
        assert_eq!(children[0].reference, "ax:4");
        assert_eq!(children[0].value.as_deref(), Some("7"));
        assert_eq!(children[1].role, "button");
        Ok(())
    }

    #[test]
    fn a_canvas_and_an_empty_iframe_are_the_unreachable_reaches() -> Result<(), BrowserError> {
        let nodes = vec![
            AxNode {
                node_id: String::from("1"),
                role: String::from("RootWebArea"),
                children: vec![String::from("2"), String::from("3")],
                backend: Some(1),
                ..AxNode::default()
            },
            AxNode {
                node_id: String::from("2"),
                role: String::from("canvas"),
                backend: Some(2),
                ..AxNode::default()
            },
            AxNode {
                node_id: String::from("3"),
                role: String::from("iframe"),
                backend: Some(3),
                ..AxNode::default()
            },
        ];
        let tree = build_ax_tree(&nodes)?;
        assert_eq!(tree.children[0].reach, Reach::Canvas);
        assert_eq!(tree.children[1].reach, Reach::CrossOriginFrame);
        Ok(())
    }

    #[test]
    fn the_network_reader_keeps_no_header() -> Result<(), BrowserError> {
        let events = vec![
            json!({"method": "Network.requestWillBeSent",
                   "params": {"request": {"method": "GET", "url": "http://127.0.0.1:8080/",
                                           "headers": {"Cookie": "secret"}}, "type": "Document"}}),
            json!({"method": "Network.responseReceived",
                   "params": {"response": {"url": "http://127.0.0.1:8080/", "status": 200,
                                            "mimeType": "text/html",
                                            "headers": {"Set-Cookie": "secret"}}, "type": "Document"}}),
        ];
        let entries = network_events(&events)?;
        assert_eq!(entries.len(), 2);
        let rendered = serde_json::to_string(&entries).map_err(|error| BrowserError::Failed {
            doing: String::from("rendering"),
            reason: error.to_string(),
        })?;
        assert!(!rendered.contains("secret"), "{rendered}");
        Ok(())
    }
}
