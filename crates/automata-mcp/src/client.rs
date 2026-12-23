//! The client: one handshake, one index, one question before every call.
//!
//! `automata-mcp`'s client is written once, over [`Transport`], so stdio and
//! streamable HTTP are two ways to move a message and not two clients. What the
//! client owns is everything that is not a wire:
//!
//! 1. **The handshake.** `initialize`, the version check, and the
//!    `notifications/initialized` that ends it.
//! 2. **The id counter and the correlation.** One request in flight, and the
//!    reply is the message whose id matches. A notification in between is
//!    recorded and skipped; a reply to an id nobody sent is a protocol failure.
//! 3. **The index.** `tools/list` is paginated into a [`ToolIndex`], which is
//!    what a model sees. A tool that is not in the index cannot be called, so the
//!    only way to reach a schema is to have discovered it.
//! 4. **The question.** Every call asks the [`Gate`] first, and the three answers
//!    are three outcomes: `allow` sends, `ask` with nobody to answer it is a
//!    denial, `deny` is [`McpError::Denied`] naming the server and the tool.
//! 5. **Health and the restart bound.** A transport failure marks the server
//!    dead, and a restart is counted: past the budget it is
//!    [`McpError::RestartExhausted`] rather than an unbounded loop of `spawn`.
//!
//! # The order inside a call, and why it is that order
//!
//! ```text
//! health            a dead server is unavailable, not a question for a human
//! index             a tool nobody discovered has no schema and no destructiveness
//! gate              the question, with the tool's destructiveness
//! transport.send    the call
//! transport.next    the reply
//! ```
//!
//! Health before the gate is deliberate: asking a human to approve a call that
//! cannot be made spends their attention for nothing. The gate before the send is
//! the invariant: there is no path from [`Client::call`] to a transport that does
//! not pass the `match` on the verdict.
//!
//! # A tool that ran and failed is not a refusal
//!
//! MCP reports a tool's own failure inside the result, with `isError: true`, and
//! the harness's rule is that `[]` and a refusal are different shapes. So
//! [`Client::call`] returns the result as the server sent it; a caller reads
//! `isError`, exactly as it would read `content`. A transport refusal - the
//! server died, the frame was not JSON-RPC, the policy said no - is an `Err`, and
//! the two are never confused.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::error::McpError;
use crate::gate::{Call, Decision, Gate};
use crate::index::ToolIndex;
use crate::message::{Id, Message, Outcome, PROTOCOL_VERSION};
use crate::transport::Transport;

/// How many messages a server may send before the reply to an outstanding
/// request, before the client calls it a protocol failure.
const MAX_SKIPPED: usize = 64;

/// How many `tools/list` pages the client will follow.
const MAX_PAGES: u32 = 64;

/// The notification a server sends when its tool list changed.
const TOOLS_CHANGED: &str = "notifications/tools/list_changed";

/// What a server said about itself during the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    name: String,
    version: String,
    protocol: String,
}

impl ServerInfo {
    /// The server's name, as it declared it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The server's version.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The protocol version the server answered with.
    #[must_use]
    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    fn parse(result: &Value) -> Option<ServerInfo> {
        let info = result.get("serverInfo")?;
        Some(ServerInfo {
            name: info.get("name")?.as_str()?.to_owned(),
            version: info
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            protocol: result.get("protocolVersion")?.as_str()?.to_owned(),
        })
    }
}

/// Whether a server is answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// Never started, or shut down after being idle.
    Idle,
    /// Started, and the handshake has not finished.
    Starting,
    /// Handshaken and answering.
    Running,
    /// A transport failure, or a process that exited.
    Dead,
}

impl std::fmt::Display for Health {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Dead => "dead",
        })
    }
}

/// One MCP server, reached over one transport, with the gate in front of it.
pub struct Client {
    server: String,
    transport: Box<dyn Transport>,
    gate: Arc<dyn Gate>,
    index: ToolIndex,
    next_id: u64,
    health: Health,
    restarts: u32,
    budget: u32,
    has_human: bool,
    tools_changed: bool,
}

impl Client {
    /// A client for one server.
    ///
    /// The gate is a required argument and there is no constructor without one:
    /// a client that cannot ask cannot be built.
    #[must_use]
    pub fn new(
        server: impl Into<String>,
        transport: Box<dyn Transport>,
        gate: Arc<dyn Gate>,
    ) -> Client {
        Client {
            server: server.into(),
            transport,
            gate,
            index: ToolIndex::new(),
            next_id: 0,
            health: Health::Idle,
            restarts: 0,
            budget: 3,
            has_human: false,
            tools_changed: false,
        }
    }

    /// How many restarts this client may attempt before it stays dead.
    #[must_use]
    pub fn with_restart_budget(mut self, budget: u32) -> Client {
        self.budget = budget;
        self
    }

    /// Whether a human is attached to answer an `ask`.
    ///
    /// Default false, and false is the safe value: an `ask` with nobody to answer
    /// it is a denial, so a headless run that forgot to say otherwise refuses
    /// rather than waiting for a prompt that will never come.
    #[must_use]
    pub fn with_human(mut self, has_human: bool) -> Client {
        self.has_human = has_human;
        self
    }

    /// The server's name.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The tool index.
    #[must_use]
    pub fn index(&self) -> &ToolIndex {
        &self.index
    }

    /// Whether the server is answering.
    #[must_use]
    pub fn health(&self) -> Health {
        self.health
    }

    /// How many restarts this client has spent.
    #[must_use]
    pub fn restarts(&self) -> u32 {
        self.restarts
    }

    /// Whether the server said its tool list changed since the last discovery.
    #[must_use]
    pub fn tools_changed(&self) -> bool {
        self.tools_changed
    }

    /// Handshake: `initialize`, the version check, `notifications/initialized`.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the server's answer carries no
    /// `serverInfo`, or names a protocol version this client does not speak.
    pub fn initialize(&mut self) -> Result<ServerInfo, McpError> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "automata", "version": env!("CARGO_PKG_VERSION")},
        });
        let result = self.exchange("initialize", params)?;
        let info = ServerInfo::parse(&result).ok_or_else(|| McpError::Protocol {
            server: self.server.clone(),
            reason: "the `initialize` result carries no `serverInfo` or no `protocolVersion`"
                .to_owned(),
        })?;
        if info.protocol != PROTOCOL_VERSION {
            return Err(McpError::Protocol {
                server: self.server.clone(),
                reason: format!(
                    "the server speaks `{}` and this client speaks `{PROTOCOL_VERSION}`",
                    info.protocol
                ),
            });
        }
        self.transport.send(&Message::notification(
            "notifications/initialized",
            json!({}),
        ))?;
        self.health = Health::Running;
        Ok(info)
    }

    /// Discover every tool the server lists, into the index.
    ///
    /// Returns how many entries the server sent, across every page.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when a page carries no `tools` array, or
    /// when the pagination does not end within a bounded number of pages.
    pub fn discover(&mut self) -> Result<usize, McpError> {
        let mut cursor: Option<String> = None;
        let mut pages = 0_u32;
        let mut seen = 0_usize;
        loop {
            pages += 1;
            if pages > MAX_PAGES {
                return Err(McpError::Protocol {
                    server: self.server.clone(),
                    reason: format!("`tools/list` did not end within {MAX_PAGES} pages"),
                });
            }
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let result = self.exchange("tools/list", params)?;
            let tools = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| McpError::Protocol {
                    server: self.server.clone(),
                    reason: "the `tools/list` result carries no `tools` array".to_owned(),
                })?;
            seen += tools.len();
            self.index.extend(&self.server, tools)?;
            match result.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() => cursor = Some(next.to_owned()),
                _ => break,
            }
        }
        self.tools_changed = false;
        Ok(seen)
    }

    /// Call one tool, after asking the gate.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the server is not running,
    /// [`McpError::UnknownTool`] when the tool is not in the index,
    /// [`McpError::Denied`] when the policy refused it, and
    /// [`McpError::NeedsConsent`] when the policy asked and nobody could answer.
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Result<Value, McpError> {
        if self.health != Health::Running {
            return Err(McpError::Unavailable {
                server: self.server.clone(),
                reason: format!("the server is {}, not running", self.health),
            });
        }
        let Some(entry) = self.index.get(&self.server, tool) else {
            return Err(McpError::UnknownTool {
                server: self.server.clone(),
                tool: tool.to_owned(),
            });
        };
        let call = Call::new(self.server.clone(), tool, entry.destructive());
        let verdict = self
            .gate
            .decide(&call)
            .for_call(&call)
            .settle(self.has_human);
        match verdict.decision() {
            Decision::Allow => {}
            Decision::Ask => {
                return Err(McpError::NeedsConsent {
                    server: self.server.clone(),
                    tool: tool.to_owned(),
                });
            }
            Decision::Deny => {
                return Err(McpError::Denied {
                    server: self.server.clone(),
                    tool: tool.to_owned(),
                    reason: verdict.basis().describe().to_owned(),
                });
            }
        }
        self.exchange("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    /// Ask the server whether it is alive, and record the answer.
    ///
    /// # Errors
    ///
    /// Returns whatever the exchange failed with, and marks the server dead.
    pub fn ping(&mut self) -> Result<(), McpError> {
        match self.exchange("ping", json!({})) {
            Ok(_result) => {
                self.health = Health::Running;
                Ok(())
            }
            Err(error) => {
                self.health = Health::Dead;
                Err(error)
            }
        }
    }

    /// Close the transport and mark the server idle.
    ///
    /// # Idleness is the caller's to detect, not this type's
    ///
    /// This method is named for what it is *for*, not for what it measures: it
    /// shuts down whenever it is called. There is no clock here, no last-used
    /// timestamp and no timer, so a client cannot know whether a server has been
    /// idle for a minute or a day - and it should not, because the answer
    /// depends on a scheduler this crate does not own. The daemon's session
    /// loop holds the clock, sees the calls, and decides; this is the operation
    /// it calls when its own rule says "now".
    ///
    /// A client that gained a timer would be a second scheduler beside the
    /// daemon's, and the two would disagree about which one gets to stop a
    /// server a call is about to reach.
    ///
    /// # Errors
    ///
    /// Returns the transport's close refusal, after marking the server idle: a
    /// close that failed still leaves nothing to talk to.
    pub fn idle_shutdown(&mut self) -> Result<(), McpError> {
        let result = self.transport.close();
        self.health = Health::Idle;
        result
    }

    /// Replace the transport and handshake again, if the budget allows.
    ///
    /// The bound is per client and it is not reset: a server that dies four times
    /// is a server somebody has to look at, and a loop that restarts it forever
    /// is a loop that hides the fourth death.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::RestartExhausted`] when the budget is spent, and the
    /// handshake's refusals when the new transport cannot complete one.
    pub fn restart(&mut self, transport: Box<dyn Transport>) -> Result<ServerInfo, McpError> {
        if self.restarts >= self.budget {
            return Err(McpError::RestartExhausted {
                server: self.server.clone(),
                attempts: self.budget,
            });
        }
        self.restarts += 1;
        // A close that fails is the reason the restart is happening; the new
        // transport replaces the old one either way.
        let _closed = self.transport.close();
        self.transport = transport;
        self.health = Health::Starting;
        self.initialize()
    }

    /// One request and its reply.
    fn exchange(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        self.next_id = self.next_id.wrapping_add(1);
        let id = Id::Number(self.next_id);
        let request = Message::request(id.clone(), method, params);
        self.send(&request)?;
        for _skipped in 0..MAX_SKIPPED {
            let message = self.receive()?;
            match message {
                Message::Response {
                    id: answered,
                    outcome,
                } if answered == id => {
                    return match outcome {
                        Outcome::Ok(result) => Ok(result),
                        Outcome::Err(error) => Err(McpError::Rpc {
                            server: self.server.clone(),
                            method: method.to_owned(),
                            code: error.code,
                            message: error.message,
                        }),
                    };
                }
                Message::Notification { method, .. } => {
                    if method == TOOLS_CHANGED {
                        self.tools_changed = true;
                    }
                }
                Message::Request { method, .. } => {
                    return Err(McpError::Protocol {
                        server: self.server.clone(),
                        reason: format!(
                            "the server sent the request `{method}`, and this client declares \
                             no capability for it"
                        ),
                    });
                }
                Message::Response { id: answered, .. } => {
                    return Err(McpError::Protocol {
                        server: self.server.clone(),
                        reason: format!(
                            "the server answered id `{answered}` while `{id}` was outstanding"
                        ),
                    });
                }
            }
        }
        Err(McpError::Protocol {
            server: self.server.clone(),
            reason: format!("the server sent no reply to `{method}` within {MAX_SKIPPED} messages"),
        })
    }

    fn send(&mut self, message: &Message) -> Result<(), McpError> {
        let result = self.transport.send(message);
        if let Err(error) = result {
            self.observe(&error);
            return Err(error);
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Message, McpError> {
        let result = self.transport.next();
        if let Err(error) = &result {
            self.observe(error);
        }
        result
    }

    /// A transport that cannot answer is a dead server, and nothing else is.
    fn observe(&mut self, error: &McpError) {
        if matches!(
            error,
            McpError::Unavailable { .. }
                | McpError::NoReply { .. }
                | McpError::Exchange { .. }
                | McpError::Http { .. }
        ) {
            self.health = Health::Dead;
        }
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("server", &self.server)
            .field("health", &self.health)
            .field("tools", &self.index.len())
            .field("restarts", &self.restarts)
            .finish_non_exhaustive()
    }
}

/// Every server this session holds, so one dead server degrades its own tools.
///
/// The catalog is the union of the live indexes and the call routes to one
/// client, so a server whose transport failed answers
/// [`McpError::Unavailable`] for its own tools and changes nothing about the
/// others. That is the review checklist's third line, and it is a property of the
/// routing rather than of a try/catch around a loop.
#[derive(Debug, Default)]
pub struct Servers {
    clients: Vec<Client>,
}

impl Servers {
    /// No servers.
    #[must_use]
    pub fn new() -> Servers {
        Servers::default()
    }

    /// Add one client. A second client with the same server name replaces the
    /// first, so a restart does not leave two.
    pub fn add(&mut self, client: Client) {
        self.clients.retain(|held| held.server != client.server);
        self.clients.push(client);
    }

    /// Every client, in addition order.
    #[must_use]
    pub fn clients(&self) -> &[Client] {
        &self.clients
    }

    /// One client.
    #[must_use]
    pub fn client(&self, server: &str) -> Option<&Client> {
        self.clients.iter().find(|client| client.server == server)
    }

    /// One client, mutably.
    #[must_use]
    pub fn client_mut(&mut self, server: &str) -> Option<&mut Client> {
        self.clients
            .iter_mut()
            .find(|client| client.server == server)
    }

    /// The catalog: every live server's tools, name and description only.
    #[must_use]
    pub fn catalog(&self) -> Value {
        let mut tools: Vec<Value> = Vec::new();
        for client in &self.clients {
            if let Value::Array(entries) = client.index.summaries() {
                tools.extend(entries);
            }
        }
        json!({"tools": tools})
    }

    /// One tool's schema, from the server that declares it.
    #[must_use]
    pub fn schema(&self, server: &str, tool: &str) -> Option<&Value> {
        self.client(server)?.index.schema(server, tool)
    }

    /// Call one tool on one server.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::UnknownServer`] when no client holds that name, and
    /// otherwise whatever that client's call refused with.
    pub fn call(&mut self, server: &str, tool: &str, arguments: &Value) -> Result<Value, McpError> {
        let Some(client) = self.client_mut(server) else {
            return Err(McpError::UnknownServer {
                server: server.to_owned(),
            });
        };
        client.call(tool, arguments)
    }

    /// One server's health.
    #[must_use]
    pub fn health(&self, server: &str) -> Option<Health> {
        self.client(server).map(Client::health)
    }
}
