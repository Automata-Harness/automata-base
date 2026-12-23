//! `ai.mcp`: another server's tools, reached without their schemas.
//!
//! `SPEC.md` 6, mechanism 3, is the constraint: "MCP tools behind a search index,
//! not eager schemas". `automata-mcp` is the client and owns the handshake, the
//! transport, the index and the question in front of every call (X7.5). This
//! module is the **capability surface** over it. It adds three things: two of them
//! are capabilities, and the third is the seam a client needs before it can be
//! built at all.
//!
//! 1. **The catalog.** `mcp.list` and `mcp.search` answer with four fields per
//!    tool - `server`, `name`, `description`, `destructive` - and no schema.
//!    That is the same shape [`automata_mcp::Servers::catalog`] renders, so a model
//!    that reads this surface and a model that reads the catalog see one
//!    vocabulary. A schema is reachable only by `mcp.schema`, for a tool that was
//!    discovered, and only when a caller asks for it.
//! 2. **The call.** `mcp.call` validates the arguments against the chosen tool's
//!    schema, hands the call to `automata_mcp`, and records one audit line. The
//!    permission question is not asked here: it is asked by
//!    [`automata_mcp::Client::call`], behind a `Gate` this module supplies, so there is
//!    no path from this surface to a transport that skips it.
//! 3. **The two adapters, which now live next door.** [`BrokerGate`] is
//!    `automata_mcp::Gate` over `automata_permissions::Broker`, and [`SecretStore`] is
//!    `automata_mcp::SecretBroker` over `automata_secrets::Broker`; both are defined in
//!    `automata-mcp` and re-exported here. `Gate`, `Exchange` and `SecretBroker` are
//!    that crate's types, so the crate that declares a trait is the crate whose
//!    `impl` the orphan rule permits - the adapters were in this one only because
//!    X7.5 claimed no census edge for the crate that owns them. Each is one
//!    `match` and no policy of its own.
//!
//! # Why `McpError` is reused rather than wrapped
//!
//! A denial, a dead server and a missing credential are three different things a
//! caller acts on differently, and [`automata_mcp::McpError`] already separates them
//! into three variants with three codes. A wrapper here would be a second enum
//! to keep in step with the first, and the first is the one the client's tests
//! pin. So this surface renders an `McpError` as the bridge's envelope, with the
//! server, the tool and the route in `details`, and never restates it.
//!
//! # The audit line, and what it never holds
//!
//! `docs/permissions.md` says a call's resource is what the explanation and the
//! audit line hold. For an MCP call that resource is `server/tool`, and the line
//! this surface records is `{action, server, tool, outcome, code}`. It does
//! **not** hold the arguments: an argument is caller-supplied text that can carry
//! a token, and a record of what was called is not a record of what was said. The
//! permission decision itself is the broker's, in the `Gate`; this line is the
//! call's, in the surface. Both name the same resource.
//!
//! # The schema check is a subset, and it says so
//!
//! `mcp.call` refuses an argument object the tool's `inputSchema` provably
//! rejects: a `required` property that is absent, and a property the schema does
//! not name when it declares `additionalProperties: false`. Types, enums,
//! formats, ranges and nested schemas are the **server's** to check - a second
//! full validator here would be a second answer to "is this a valid call", and
//! the two would eventually disagree. The subset is what a caller can be told
//! before a round trip, and nothing more.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use automata_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorCode, ErrorEnvelope, NativeHandler, SchemaError,
    ValueKind,
};
use automata_kernel::capability::{CallContext, Determinism};
use automata_mcp::{Client, Gate, McpError, Servers, ToolEntry, Transport};
use serde_json::{Value, json};

use crate::fs::Workspace;

/// The catalog, all servers or one.
pub const LIST: &str = "mcp.list";

/// The catalog, filtered by a word in a name or a description.
pub const SEARCH: &str = "mcp.search";

/// One tool's full input schema, on demand.
pub const SCHEMA: &str = "mcp.schema";

/// One tool call. The same string as the permission action `docs/permissions.md`
/// names, so the capability and the question it asks cannot drift apart.
pub const CALL: &str = automata_mcp::ACTION;

/// How many candidates a refusal names.
const CLOSEST: usize = 5;

/// How many audit lines the surface keeps before it drops the oldest.
const AUDIT_LINES: usize = 256;

/// The determinism every capability here declares.
///
/// None of the four can be memoized. The catalog is a server's tool list, which
/// changes with `notifications/tools/list_changed`; a schema belongs to an entry
/// that can be replaced by a later discovery; and a call is world state by
/// definition. A deterministic declaration would let the registry return the
/// first answer for the rest of the kernel, which is the one thing a catalog must
/// never do.
const DETERMINISM: Determinism = Determinism::Nondeterministic;

/// Where one server is reached, for a refusal that has to say what to look at.
///
/// It holds no behaviour and no policy: the transport itself is the client's, and
/// this is the diagnostic half a caller needs after a failure. It is set at the
/// same call that attaches the client, so the two cannot disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// A sandboxed child over stdin and stdout, with the file its diagnostics are
    /// appended to.
    ///
    /// `automata_mcp::ChildSpec::with_stderr` is required before a child may start, so
    /// this path is one that exists by construction rather than by convention.
    Stdio {
        /// The stderr artifact the child was started with.
        stderr: PathBuf,
    },
    /// A streamable-HTTP endpoint.
    ///
    /// It carries no address on purpose: a URL may hold a token in its query, and
    /// `docs/permissions.md` says a token in a query must not become a pattern or
    /// an audit line. A refusal names the transport and the server, never the URL.
    Http,
}

impl Route {
    /// The transport's name, as a refusal spells it.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http => "http",
        }
    }

    /// The route as a refusal's `details.transport` carries it.
    #[must_use]
    pub fn details(&self) -> Value {
        match self {
            Self::Stdio { stderr } => json!({
                "kind": self.kind(),
                "stderr": stderr.display().to_string(),
            }),
            Self::Http => json!({"kind": self.kind()}),
        }
    }
}

/// Whether a call reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOutcome {
    /// The server answered. The answer is the call's result, `isError` and all.
    Answered,
    /// The gate, the schema check or the transport refused.
    Refused,
}

impl CallOutcome {
    /// The word the audit line carries.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Refused => "refused",
        }
    }
}

/// One `mcp.call`, as the audit log records it.
///
/// The resource is `server/tool`, spelled as `docs/permissions.md` spells it. The
/// arguments are deliberately absent: see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLine {
    server: String,
    tool: String,
    outcome: CallOutcome,
    code: Option<ErrorCode>,
}

impl AuditLine {
    /// The server.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The tool.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whether the call reached the server.
    #[must_use]
    pub fn outcome(&self) -> CallOutcome {
        self.outcome
    }

    /// The code the call was refused with, or `None` when it was answered.
    #[must_use]
    pub fn code(&self) -> Option<ErrorCode> {
        self.code
    }

    /// The line as a log record: the action, the resource, the outcome, the code.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut line = json!({
            "action": CALL,
            "server": self.server,
            "tool": self.tool,
            "outcome": self.outcome.as_str(),
        });
        if let Some(code) = self.code {
            line["code"] = json!(code.as_str());
        }
        line
    }
}

/// The lines this surface has recorded, and how many it had to drop.
///
/// Bounded rather than unbounded: a daemon holds one surface for the life of a
/// session, and a `Vec` that grows with every call is a leak with a nice name.
/// The bound drops the oldest line and counts the drop, because a record that
/// loses an entry silently is a record nobody can trust - the same rule that
/// makes a cleanup raise rather than swallow.
#[derive(Debug, Default)]
struct Audit {
    lines: Mutex<VecDeque<AuditLine>>,
    dropped: AtomicU64,
}

impl Audit {
    fn record(&self, line: AuditLine) {
        let mut lines = lock(&self.lines);
        if lines.len() == AUDIT_LINES {
            lines.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        lines.push_back(line);
    }

    fn lines(&self) -> Vec<AuditLine> {
        lock(&self.lines).iter().cloned().collect()
    }

    fn drain(&self) -> Vec<AuditLine> {
        lock(&self.lines).drain(..).collect()
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// The MCP surface: the servers this session holds, the gate in front of them,
/// and the audit lines they produce.
///
/// A clone is another handle to the same servers and the same record, not a
/// second surface: a declared capability's handler is a closure that outlives the
/// value it was built from, and every handler has to reach the one client per
/// server, or a restart would leave two.
#[derive(Clone)]
pub struct Mcp {
    inner: Arc<Inner>,
}

struct Inner {
    gate: Arc<dyn Gate>,
    servers: Mutex<Servers>,
    routes: Mutex<BTreeMap<String, Route>>,
    audit: Audit,
    /// Whether a human is attached to answer an `ask`. An atomic rather than a
    /// field behind the `Arc` because the flag is read when a client is built and
    /// a builder sets it before the first clone; `Arc::get_mut` would have made a
    /// late set a silent no-op.
    has_human: AtomicBool,
}

impl std::fmt::Debug for Mcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mcp")
            .field("servers", &self.server_names())
            .field("audit", &self.inner.audit.lines().len())
            .finish_non_exhaustive()
    }
}

impl Mcp {
    /// A surface with no servers, gated by `gate`.
    ///
    /// The gate is a required argument for the same reason
    /// [`automata_mcp::Client::new`]'s is: a surface that cannot ask cannot be built,
    /// so there is no path from a capability here to a transport that skips the
    /// question.
    #[must_use]
    pub fn new(gate: Arc<dyn Gate>) -> Mcp {
        Mcp {
            inner: Arc::new(Inner {
                gate,
                servers: Mutex::new(Servers::new()),
                routes: Mutex::new(BTreeMap::new()),
                audit: Audit::default(),
                has_human: AtomicBool::new(false),
            }),
        }
    }

    /// A surface over the workspace's own permission broker.
    ///
    /// This is the seam the daemon declares: the same `Broker`, with the same
    /// policy layers, that `ai.fs` and `ai.vault` ask. The instant and the spent
    /// grants are the workspace's, passed to the gate so a grant is judged at the
    /// instant and against the used set the daemon recorded, not at the epoch
    /// with nothing spent. The presence of a human defaults to a capability's
    /// answer - no human - because a workspace's is private to it; a caller that
    /// needs different values builds [`BrokerGate`] itself.
    #[must_use]
    pub fn for_workspace(workspace: &Workspace) -> Mcp {
        Mcp::new(Arc::new(
            BrokerGate::new(workspace.broker().clone())
                .with_instant(workspace.at_ms())
                .with_consumed(workspace.consumed().clone()),
        ))
    }

    /// Say whether a human is attached to answer an `ask`.
    ///
    /// Default false, and false is the safe value: an `ask` with nobody to answer
    /// it is a denial, so a headless run refuses rather than waiting for a prompt
    /// that will never come. The flag is applied to every client this surface
    /// builds, at the one place a client is built.
    #[must_use]
    pub fn with_human(self, has_human: bool) -> Self {
        self.inner.has_human.store(has_human, Ordering::Relaxed);
        self
    }

    /// Start a server's transport, handshake, discover its tools, and hold it.
    ///
    /// A server is attached **ready**: the handshake and the discovery happen
    /// here, so a client that was never initialized cannot be added. That is not
    /// tidiness - a client that has not handshaken answers every call
    /// `mcp.server_unavailable`, and a server with an empty index answers every
    /// call `tool.unknown`, and neither says which step was skipped. A failure
    /// here is the server's own refusal, naming the server.
    ///
    /// A second attach with the same server name replaces the first, which is
    /// what a restart is.
    ///
    /// # Errors
    ///
    /// Returns whatever the handshake or the discovery refused with:
    /// [`McpError::Spawn`] or [`McpError::Config`] for a child that cannot start,
    /// [`McpError::Protocol`] for a server that does not speak this version, and
    /// [`McpError::Unavailable`] for one that stopped answering.
    pub fn attach(&self, route: Route, transport: Box<dyn Transport>) -> Result<(), McpError> {
        let server = transport.server().to_owned();
        let mut client = Client::new(server.clone(), transport, Arc::clone(&self.inner.gate))
            .with_human(self.inner.has_human.load(Ordering::Relaxed));
        client.initialize()?;
        client.discover()?;
        lock(&self.inner.servers).add(client);
        lock(&self.inner.routes).insert(server, route);
        Ok(())
    }

    /// Every audit line recorded so far, oldest first.
    #[must_use]
    pub fn audit(&self) -> Vec<AuditLine> {
        self.inner.audit.lines()
    }

    /// Take every audit line, leaving the record empty.
    ///
    /// The shape a daemon uses: hold the surface for the session's life and hand
    /// each call's line to the audit log. Nothing drains it today - the daemon's
    /// audit log is not wired to this surface yet - so a session's lines stay in
    /// the bounded record below and the bound is what keeps that honest.
    #[must_use]
    pub fn drain_audit(&self) -> Vec<AuditLine> {
        self.inner.audit.drain()
    }

    /// How many lines the bound dropped, so a truncated record says so.
    #[must_use]
    pub fn audit_dropped(&self) -> u64 {
        self.inner.audit.dropped()
    }

    /// One server's route, for a refusal's `details.transport`.
    fn route(&self, server: &str) -> Option<Route> {
        lock(&self.inner.routes).get(server).cloned()
    }

    /// The servers this surface holds, by name, in attach order.
    fn server_names(&self) -> Vec<String> {
        lock(&self.inner.servers)
            .clients()
            .iter()
            .map(|client| client.server().to_owned())
            .collect()
    }

    /// The catalog's entries, four fields each, from every server or from one.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::UnknownServer`] when `server` names no client, so a
    /// typo is a refusal rather than an empty catalog that reads as "no tools".
    fn summaries(&self, server: Option<&str>) -> Result<Value, McpError> {
        let servers = lock(&self.inner.servers);
        let mut tools: Vec<Value> = Vec::new();
        match server {
            Some(name) => {
                let client = servers
                    .client(name)
                    .ok_or_else(|| McpError::UnknownServer {
                        server: name.to_owned(),
                    })?;
                for entry in client.index().entries() {
                    tools.push(entry.summary());
                }
            }
            None => {
                for client in servers.clients() {
                    for entry in client.index().entries() {
                        tools.push(entry.summary());
                    }
                }
            }
        }
        Ok(json!({"tools": tools}))
    }

    /// The entries whose name or description contains `query`, four fields each.
    ///
    /// The match is [`automata_mcp::ToolIndex::search`]'s: a case-insensitive
    /// substring, in the server's own order. It is deterministic and it is not a
    /// ranking, for the reason that module gives.
    fn search(&self, query: &str) -> Value {
        let tools: Vec<Value> = {
            let servers = lock(&self.inner.servers);
            servers
                .clients()
                .iter()
                .flat_map(|client| client.index().search(query))
                .map(ToolEntry::summary)
                .collect()
        };
        json!({"tools": tools})
    }

    /// One tool's schema, cloned out of the index.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::UnknownServer`] when no client holds that name, and
    /// [`McpError::UnknownTool`] when the server's index does not hold that tool.
    /// A tool nobody discovered has no schema to load, which is the whole point of
    /// the index.
    fn schema_of(&self, server: &str, tool: &str) -> Result<Value, McpError> {
        let servers = lock(&self.inner.servers);
        if servers.client(server).is_none() {
            return Err(McpError::UnknownServer {
                server: server.to_owned(),
            });
        }
        servers
            .schema(server, tool)
            .cloned()
            .ok_or_else(|| McpError::UnknownTool {
                server: server.to_owned(),
                tool: tool.to_owned(),
            })
    }

    /// One call, through the client, which asks the gate before it sends.
    ///
    /// # Errors
    ///
    /// Returns whatever the client refused with: [`McpError::Unavailable`] for a
    /// server that is not running, [`McpError::UnknownTool`],
    /// [`McpError::Denied`], [`McpError::NeedsConsent`] and the transport's own
    /// refusals. A tool that ran and failed is `Ok` with `isError: true`; the two
    /// are never confused.
    fn send(&self, server: &str, tool: &str, arguments: &Value) -> Result<Value, McpError> {
        // One lock for every server, because a call mutates the client's id
        // counter and its health: two calls interleaving on one server would
        // interleave their ids. The cost is that a discovery waits for a call in
        // flight, which is the same order a session asks in.
        lock(&self.inner.servers).call(server, tool, arguments)
    }

    /// One server's tool names, in index order; none when it holds no client.
    fn tool_names(&self, server: &str) -> Vec<String> {
        let servers = lock(&self.inner.servers);
        servers.client(server).map_or_else(Vec::new, |client| {
            client
                .index()
                .entries()
                .iter()
                .map(|entry| entry.name().to_owned())
                .collect()
        })
    }

    /// The tool names nearest `query` on `server`, for a refusal's `closest`.
    fn closest_tools(&self, server: &str, query: &str) -> Vec<String> {
        let names = self.tool_names(server);
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        closest(query, &borrowed)
    }

    /// The server names nearest `query`, for a refusal's `closest`.
    fn closest_servers(&self, query: &str) -> Vec<String> {
        let names = self.server_names();
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        closest(query, &borrowed)
    }

    /// Record one call's line, from the code the caller was given.
    ///
    /// `None` is an answered call. Every other value is the code the refusal
    /// carried, so the line and the answer a model reads cannot disagree - a line
    /// that recorded the gate's decision instead would say "allowed" about a
    /// destructive tool the client raised to `ask` and settled to a denial.
    fn record(&self, server: &str, tool: &str, code: Option<ErrorCode>) {
        self.inner.audit.record(AuditLine {
            server: server.to_owned(),
            tool: tool.to_owned(),
            outcome: if code.is_some() {
                CallOutcome::Refused
            } else {
                CallOutcome::Answered
            },
            code,
        });
    }
}

/// The two adapters, re-exported from the crate that declares their traits.
///
/// X7.5b moved them: `Gate`, `Exchange` and `SecretBroker` are `automata-mcp`'s, so
/// the crate that declares a trait is the crate whose `impl` the orphan rule
/// permits, and `automata-tools` was holding the adapters only because X7.5 claimed
/// no census edge. The names stay here because this module's surface - and its
/// tests - refer to them, and a re-export is one name for one type rather than
/// a second one.
pub use automata_mcp::{BrokerGate, SecretStore};

/// The hand-written prompt for the `ai.mcp` REPL module.
///
/// Injected into the compiled request's `repl` section and exposed as
/// `ai.mcp.__prompt__`. It covers the four tools, the no-schema rule, and the
/// permission and refusal paths.
const MODULE_PROMPT: &str = r#"### ai.mcp
Namespace: ai.mcp
Available tools: list, search, schema, call

Purpose:
  Discover configured MCP server tools without eager schemas, read one tool's
  schema on demand, and call it through the permission broker.

When to use / when not to use:
  Use list or search to find a server and tool, schema for its arguments, call
  to run it. Do not use list or search for schemas, schema to discover or run a
  tool, or call with guessed names or arguments.

How to use:
  ai.mcp.list(server=None) lists all servers or one named server.
  ai.mcp.search(query) does unranked case-insensitive substring matching on
  name and description. Both return {"tools": [...]}: entries carry only server,
  name, description, destructive. ai.mcp.schema(server, tool) returns server,
  tool and schema. ai.mcp.call(server, tool, **arguments) passes arguments as
  keywords (omitted means {}) and returns the result unchanged.
  Example: ai.mcp.search(query="vault"), ai.mcp.schema(server="notes",
  tool="write_note"), ai.mcp.call(server="notes", tool="write_note", text="hi").

Good practices:
- When the server is unknown, search first; choose by description and
  destructive; use details.closest after tool.unknown.
- Read one chosen schema once; pass only arguments it names.
- Check isError in the result.

Bad practices:
- Do not expect schemas from list or search, or load more than one: no schema
  is paid for twice.
- Do not treat isError: true as a refusal, or blindly retry permission
  refusals.

Limits and refusals:
- Only ai.mcp.schema returns a schema, for exactly the named tool.
- Unknown server or tool: tool.unknown with nearest names in details.closest.
- call validates before sending: missing required or undeclared properties
  (when additionalProperties: false) raise tool.invalid_argument and send
  nothing; the server checks types, enums and nested schemas.
- Permission mcp.call on server/tool is asked before sending; class default
  deny; destructive tools need an explicit rule; denial is permission.denied,
  unanswered ask permission.ask_timeout. Every call records one audit line
  (action, server, tool, outcome, code), never arguments.
- An unavailable server raises mcp.server_unavailable with transport details
  (stdio includes the stderr artifact)."#;

/// The four capability schemas, in the order `mcp.list` documents them.
///
/// # Errors
///
/// [`SchemaError`] when one of the constant declarations is not a valid
/// capability. The declarations are constants, so a failure is a bug in them.
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        list_schema()?,
        search_schema()?,
        schema_schema()?,
        call_schema()?,
    ])
}

/// `mcp.list`: the catalog, all servers or one.
///
/// # Errors
///
/// [`SchemaError`] when the declaration is not a valid capability.
pub fn list_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        LIST,
        DETERMINISM,
        "List the tools the configured MCP servers offer, without their schemas.",
    )?
    .described(
        "Returns `tools`: one entry per tool, with `server`, `name`, `description` and \
         `destructive`, and nothing else. No input schema is included and none is \
         fetched: a schema is loaded only by `mcp.schema`, for a tool that was \
         discovered here.\n\
         \n\
         `server` narrows the answer to one configured server; an empty string or no \
         argument lists every server. A name that no client holds is refused with \
         `tool.unknown` and the nearest server names in `details.closest`, so a typo \
         is a refusal rather than an empty catalog that reads as `no tools`.\n\
         \n\
         `destructive` follows MCP's annotation defaults: a tool that declares nothing \
         is destructive, and a tool that declares `readOnlyHint: true` is not.\n\
         \n\
         Use this to learn a tool's name, not for its arguments: no schema comes \
         back, so read `mcp.schema` for the one tool you picked instead of guessing \
         its parameters from the description. When the catalog is too long to read \
         whole, narrow it with `mcp.search` instead of scanning every entry.",
    )
    .optional_parameter(
        "server",
        ValueKind::String,
        "One configured server, or the empty string for all of them.",
    )?
    .returns("dict", "`tools`: a list of four-field entries, no schema."))
}

/// `mcp.search`: the catalog, filtered by a word.
///
/// # Errors
///
/// [`SchemaError`] when the declaration is not a valid capability.
pub fn search_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        SEARCH,
        DETERMINISM,
        "Find a tool by a word in its name or its description, without its schema.",
    )?
    .described(
        "Returns `tools` in the shape `mcp.list` answers with: `server`, `name`, \
         `description`, `destructive`, and no schema. The match is a \
         case-insensitive substring over the name and the description, in each \
         server's own order; it is not a ranking, so the same query answers the same \
         list twice.\n\
         \n\
         Call this when the task names a capability and you do not know which server \
         offers it, then `mcp.schema` for the one tool you chose and `mcp.call` for \
         the call.\n\
         \n\
         It is not for choosing the best of several matches: a substring match cannot \
         rank, so read each hit's `description` and decide, and read `mcp.list` \
         instead when you want the whole catalog rather than one word's matches. A \
         query that names no tool answers an empty `tools` list, which is a miss \
         rather than a suggestion.",
    )
    .parameter(
        "query",
        ValueKind::String,
        "A word or a phrase from a tool's name or description.",
    )?
    .returns(
        "dict",
        "`tools`: the matching four-field entries, no schema.",
    ))
}

/// `mcp.schema`: one tool's schema, on demand.
///
/// # Errors
///
/// [`SchemaError`] when the declaration is not a valid capability.
pub fn schema_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        SCHEMA,
        DETERMINISM,
        "Read one discovered tool's input schema.",
    )?
    .described(
        "Returns `server`, `tool` and `schema`, the JSON Schema the server declared \
         for that tool's arguments. This is the only call that returns a schema, and \
         it returns exactly one: the one you asked for.\n\
         \n\
         A tool that was never discovered has no schema and is refused with \
         `tool.unknown`, carrying the nearest tool names in `details.closest`; call \
         `mcp.search` first. A server that is not configured is refused with the \
         nearest server names in the same field.\n\
         \n\
         Read it when the arguments are the question, not for finding out what \
         exists: it answers for the one tool you already named, so use `mcp.list` or \
         `mcp.search` instead while the name is still unknown. It does not run the \
         tool either: read the schema here, then pass the arguments to `mcp.call`.",
    )
    .parameter("server", ValueKind::String, "The configured server.")?
    .parameter(
        "tool",
        ValueKind::String,
        "The tool, as `mcp.list` spelled it.",
    )?
    .returns(
        "dict",
        "`server`, `tool`, and `schema`, the tool's input schema.",
    ))
}

/// `mcp.call`: one call, gated and audited.
///
/// # Errors
///
/// [`SchemaError`] when the declaration is not a valid capability.
pub fn call_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        CALL,
        DETERMINISM,
        "Call one MCP tool, after the permission broker allows it.",
    )?
    .described(
        "Calls `tool` on `server` with `arguments`, and returns the server's result \
         unchanged: a tool that ran and failed answers with `isError: true`, which is \
         not a refusal, and a refusal is a typed error instead.\n\
         \n\
         The arguments are checked against the tool's `inputSchema` before the call \
         leaves: a `required` property that is absent, or a property the schema does \
         not name when it declares `additionalProperties: false`, is \
         `tool.invalid_argument` and nothing is sent. Types, enums and nested schemas \
         are the server's to check.\n\
         \n\
         The permission action is `mcp.call` with the resource `server/tool`, and it \
         is asked before the call is sent. The class default is `deny`, and a \
         destructive tool is never released by a policy that has no rule for it: an \
         `ask` with nobody to answer it is a denial. Every call, refused or answered, \
         records one audit line carrying the action, the server, the tool, the outcome \
         and the code - never the arguments.\n\
         \n\
         This is the step that runs the tool, not a discovery step: the server, the \
         tool and its arguments have to be known already, so use `mcp.list` or \
         `mcp.search` to find the tool and `mcp.schema` for its arguments \
         instead of guessing them here, where a missing `required` property refuses \
         the call and nothing runs.",
    )
    .parameter("server", ValueKind::String, "The configured server.")?
    .parameter(
        "tool",
        ValueKind::String,
        "The tool, as `mcp.list` spelled it.",
    )?
    .optional_parameter(
        "arguments",
        ValueKind::Object,
        "The tool's arguments, one object; omitted means an empty object.",
    )?
    .returns("dict", "The server's own result, unchanged."))
}

/// Declare the four `mcp` capabilities on `bridge`, answered by `mcp`.
///
/// The same seam `fs::declare` and `http::declare` are: one schema, one handler,
/// and the determinism declaration is then the registry's to enforce.
///
/// # Errors
///
/// [`DeclareError::Schema`] when a schema is not a capability declaration or a
/// capability has a schema and no handler, and [`DeclareError::Descriptor`] when
/// the bridge already holds one of the four names.
pub fn declare(bridge: &mut Bridge, mcp: &Mcp) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, mcp.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("mcp", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, mcp: Mcp) -> Option<NativeHandler> {
    Some(match name {
        LIST => Box::new(move |arguments: &Value, _context: &CallContext| list(arguments, &mcp)),
        SEARCH => {
            Box::new(move |arguments: &Value, _context: &CallContext| search(arguments, &mcp))
        }
        SCHEMA => {
            Box::new(move |arguments: &Value, _context: &CallContext| schema(arguments, &mcp))
        }
        CALL => {
            Box::new(move |arguments: &Value, context: &CallContext| call(arguments, context, &mcp))
        }
        _ => return None,
    })
}

/// `mcp.list`.
fn list(arguments: &Value, mcp: &Mcp) -> Result<Value, ErrorEnvelope> {
    let server = crate::fs::text_opt(arguments, "server")
        .map(str::trim)
        .filter(|name| !name.is_empty());
    mcp.summaries(server)
        .map_err(|error| envelope(&error, mcp, server.unwrap_or_default(), None))
}

/// `mcp.search`.
fn search(arguments: &Value, mcp: &Mcp) -> Result<Value, ErrorEnvelope> {
    let query = crate::fs::text(arguments, "query").map_err(|refusal| refusal.envelope())?;
    Ok(mcp.search(query))
}

/// `mcp.schema`.
fn schema(arguments: &Value, mcp: &Mcp) -> Result<Value, ErrorEnvelope> {
    let server = crate::fs::text(arguments, "server").map_err(|refusal| refusal.envelope())?;
    let tool = crate::fs::text(arguments, "tool").map_err(|refusal| refusal.envelope())?;
    let schema = mcp
        .schema_of(server, tool)
        .map_err(|error| envelope(&error, mcp, server, Some(tool)))?;
    Ok(json!({"server": server, "tool": tool, "schema": schema}))
}

/// `mcp.call`: the schema check, the call, and the audit line.
///
/// The three steps are three refusals and they are never merged: a tool the index
/// does not hold is `tool.unknown`, an argument the schema rejects is
/// `tool.invalid_argument` and sends nothing, and the call's own refusal is
/// whatever the client produced. A caller branches on the code, so the code has
/// to say which step refused.
fn call(arguments: &Value, context: &CallContext, mcp: &Mcp) -> Result<Value, ErrorEnvelope> {
    if context.expired() {
        return Err(ErrorEnvelope::new(
            ErrorCode::KernelTimeout,
            "the call did not finish within the cell's deadline".to_owned(),
            json!({"capability": CALL}),
            "",
        ));
    }
    let server = crate::fs::text(arguments, "server").map_err(|refusal| refusal.envelope())?;
    let tool = crate::fs::text(arguments, "tool").map_err(|refusal| refusal.envelope())?;
    let supplied = match arguments.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(value) => value.clone(),
    };

    // Three steps, three refusals, and the code says which one refused: a tool
    // the index does not hold is `tool.unknown`, an argument the schema rejects is
    // `tool.invalid_argument` and sends nothing, and the call's own refusal is
    // whatever the client produced.
    let outcome = match mcp.schema_of(server, tool) {
        Err(error) => Err(envelope(&error, mcp, server, Some(tool))),
        Ok(schema) => match validate(&schema, tool, &supplied) {
            Err(refusal) => Err(refusal),
            Ok(()) => mcp
                .send(server, tool, &supplied)
                .map_err(|error| envelope(&error, mcp, server, Some(tool))),
        },
    };
    mcp.record(
        server,
        tool,
        outcome.as_ref().err().map(|refusal| refusal.code),
    );
    outcome
}

/// Refuse an argument object the tool's schema provably rejects.
///
/// The subset is stated in the module documentation: `required` and a closed
/// `properties` map. Everything else is the server's to check, and a schema that
/// says nothing about a property is a schema that permits it.
fn validate(schema: &Value, tool: &str, arguments: &Value) -> Result<(), ErrorEnvelope> {
    let Some(object) = arguments.as_object() else {
        return Err(argument(
            "arguments",
            tool,
            "it must be an object",
            json!({"tool": tool}),
        ));
    };
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !object.contains_key(name) {
                return Err(argument(
                    "arguments",
                    tool,
                    &format!("the tool requires `{name}` and it is absent"),
                    json!({"tool": tool, "missing": name}),
                ));
            }
        }
    }
    if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
        let declared = schema.get("properties").and_then(Value::as_object);
        for name in object.keys() {
            if !declared.is_some_and(|properties| properties.contains_key(name)) {
                return Err(argument(
                    "arguments",
                    tool,
                    &format!("the tool's schema does not name `{name}`"),
                    json!({"tool": tool, "unexpected": name}),
                ));
            }
        }
    }
    Ok(())
}

/// A refused argument, naming the tool and the property and quoting no value.
fn argument(parameter: &str, tool: &str, reason: &str, details: Value) -> ErrorEnvelope {
    let mut details = details;
    details["parameter"] = json!(parameter);
    ErrorEnvelope::new(
        ErrorCode::ToolInvalidArgument,
        format!("`{tool}` refused `{parameter}`: {reason}"),
        details,
        "",
    )
}

/// One client refusal as the bridge's envelope.
///
/// The details carry what a caller routes on without reading English: the server,
/// the tool when the surface knows one, the code, the transport the server is
/// reached over, and - for the two "not found" refusals - the nearest names.
/// `McpError::Unavailable` and `McpError::Denied` carry no tool, so the tool in
/// these details is the one that was asked for, not the one the error happened to
/// keep.
fn envelope(error: &McpError, mcp: &Mcp, server: &str, tool: Option<&str>) -> ErrorEnvelope {
    let mut details = json!({"server": server, "code": error.code().as_str()});
    if let Some(tool) = tool {
        details["tool"] = json!(tool);
    }
    if let Some(route) = mcp.route(server) {
        details["transport"] = route.details();
    }
    match error {
        McpError::UnknownTool { server, tool } => {
            details["closest"] = json!(mcp.closest_tools(server, tool));
        }
        McpError::UnknownServer { server } => {
            details["closest"] = json!(mcp.closest_servers(server));
        }
        _ => {}
    }
    ErrorEnvelope::new(error.code(), error.to_string(), details, "")
}

/// The candidates nearest `query`, closest first, at most [`CLOSEST`].
///
/// Two rules, in this order: a name that contains the query (or that the query
/// contains) comes first, then a name within an edit-distance bound that grows
/// with the query's length. Ties break on the name, so the answer is the same
/// twice - a suggestion list that reordered itself would be a second thing to
/// debug when the wrong tool is chosen.
fn closest(query: &str, candidates: &[&str]) -> Vec<String> {
    let needle = query.trim().to_lowercase();
    let bound = (needle.chars().count() / 2).max(1) + 1;
    let mut scored: Vec<(usize, &str)> = Vec::new();
    for name in candidates {
        let lowered = name.to_lowercase();
        let contained =
            !needle.is_empty() && (lowered.contains(&needle) || needle.contains(&lowered));
        let distance = distance(&needle, &lowered);
        if contained {
            scored.push((0, name));
        } else if distance <= bound {
            scored.push((distance, name));
        }
    }
    scored.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)));
    scored
        .into_iter()
        .take(CLOSEST)
        .map(|(_, name)| name.to_owned())
        .collect()
}

/// The Levenshtein distance between two strings, over `char`s.
///
/// Two rows rather than a matrix: the candidates are tool names, the bound is
/// small, and a distance is all the ranking needs.
fn distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    if left.is_empty() {
        return right.len();
    }
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current: Vec<usize> = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            let deletion = previous[column + 1] + 1;
            let insertion = current[column] + 1;
            current[column + 1] = substitution.min(deletion).min(insertion);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// A poisoned lock is recovered rather than propagated.
///
/// The value behind every one of these locks is a table, not an invariant: a
/// panic elsewhere must not turn this surface into a surface that refuses every
/// call for the rest of the process.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use automata_bridge::Bridge;
    use automata_kernel::capability::{CallCancels, CallContext};
    use automata_kernel::deadline::Deadline;
    use automata_kernel::protocol::{CallEvent, CallId, CellId};
    use automata_mcp::{
        Basis, Call as McpCall, Decision as McpDecision, Id, Message, Outcome, PROTOCOL_VERSION,
        SecretBroker, SecretRefusal, Transport,
    };
    use automata_permissions::{
        Broker, Consumed, Decision, Grant, McpTarget, Pattern, Policy, Resource, Rule, Scope,
    };
    use automata_secrets::{Broker as Secrets, CredentialsFile};
    use automata_testkit::TempDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A surface and the methods its transport was sent, in order.
    type Surfaced = (Mcp, Arc<Mutex<Vec<String>>>);

    /// A surface, or the reason one could not be built.
    type Surfacing = Result<Surfaced, Box<dyn std::error::Error>>;

    /// A context and an empty call event; the test fills in the arguments.
    fn setup(capability: &str) -> Result<(CallEvent, CallContext), Box<dyn std::error::Error>> {
        let context = CallContext::new(
            CellId::new("cell-mcp")?,
            Deadline::after(std::time::Duration::from_secs(5)),
            Arc::new(CallCancels::new()),
        );
        let event = CallEvent {
            id: CellId::new("cell-mcp")?,
            call: CallId::new("call-mcp")?,
            capability: capability.to_owned(),
            arguments: json!({}),
            background: false,
        };
        Ok((event, context))
    }

    /// One tool list, with a schema whose property name is a canary: a schema that
    /// reached the catalog would carry the word.
    fn tools_result() -> Value {
        json!({"tools": [
            {
                "name": "echo",
                "description": "Echo the text back.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": false,
                },
                "annotations": {"readOnlyHint": true},
            },
            {
                "name": "write_note",
                "description": "Write a note into the vault.",
                "inputSchema": {"type": "object"},
            },
        ]})
    }

    fn info_result() -> Value {
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "stand-in", "version": "0.1.0"},
        })
    }

    /// A transport that answers from a script and records the methods it was sent.
    ///
    /// The replies are the results for the ids the client assigns in order,
    /// starting at one, so a client that handshakes and discovers needs exactly
    /// two before any call.
    struct Scripted {
        server: String,
        replies: VecDeque<Message>,
        sent: Arc<Mutex<Vec<String>>>,
    }

    impl Scripted {
        fn pair(
            server: &str,
            results: Vec<Value>,
        ) -> (Box<dyn Transport>, Arc<Mutex<Vec<String>>>) {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let mut replies = VecDeque::new();
            for (index, result) in results.into_iter().enumerate() {
                replies.push_back(Message::Response {
                    id: Id::Number(index as u64 + 1),
                    outcome: Outcome::Ok(result),
                });
            }
            (
                Box::new(Scripted {
                    server: server.to_owned(),
                    replies,
                    sent: Arc::clone(&sent),
                }),
                sent,
            )
        }
    }

    impl Transport for Scripted {
        fn server(&self) -> &str {
            &self.server
        }

        fn send(&mut self, message: &Message) -> Result<(), McpError> {
            let method = match message {
                Message::Request { method, .. } | Message::Notification { method, .. } => {
                    method.clone()
                }
                Message::Response { .. } => "response".to_owned(),
            };
            lock(&self.sent).push(method);
            Ok(())
        }

        fn next(&mut self) -> Result<Message, McpError> {
            self.replies
                .pop_front()
                .ok_or_else(|| McpError::Unavailable {
                    server: self.server.clone(),
                    reason: "the script is spent".to_owned(),
                })
        }

        fn close(&mut self) -> Result<(), McpError> {
            Ok(())
        }
    }

    /// A policy that allows `mcp.call` on exactly `resource`.
    fn allowing(root: &TempDir, resource: &str) -> Result<BrokerGate, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                automata_permissions::Action::McpCall,
                Pattern::exact(resource),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        Ok(BrokerGate::new(
            Broker::new(root.path())?.with_policy(policy),
        ))
    }

    /// A surface with one scripted server named `notes` holding two tools.
    fn surface(gate: Arc<dyn Gate>, results: Vec<Value>) -> Surfacing {
        let mcp = Mcp::new(gate);
        let (transport, sent) = Scripted::pair("notes", results);
        mcp.attach(Route::Http, transport)?;
        Ok((mcp, sent))
    }

    /// A surface over the empty policy: every `mcp.call` is denied by default.
    fn denying(root: &TempDir, results: Vec<Value>) -> Surfacing {
        let gate: Arc<dyn Gate> = Arc::new(BrokerGate::new(Broker::new(root.path())?));
        surface(gate, results)
    }

    /// A workspace whose policy asks for `notes/echo`, holding `grant`, deciding
    /// at `at_ms` with `consumed` already spent.
    fn workspace_asking(
        root: &TempDir,
        grant: Grant,
        at_ms: u64,
        consumed: Consumed,
    ) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                automata_permissions::Action::McpCall,
                Pattern::exact("notes/echo"),
                Decision::Ask,
                Scope::Workspace,
            )],
        )?;
        Ok(Workspace::open(root.path())?
            .with_policy(policy)
            .with_grant(grant)
            .with_instant(at_ms)
            .with_consumed(consumed))
    }

    /// A bridge with the four capabilities declared, and a call through it.
    fn invoke(
        mcp: &Mcp,
        capability: &str,
        arguments: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, mcp)?;
        let (mut event, context) = setup(capability)?;
        event.arguments = arguments;
        Ok(bridge.call(&event, &context)?)
    }

    /// The refusal a call through the bridge produces.
    fn refused(
        mcp: &Mcp,
        capability: &str,
        arguments: Value,
    ) -> Result<ErrorEnvelope, Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, mcp)?;
        let (mut event, context) = setup(capability)?;
        event.arguments = arguments;
        match bridge.call(&event, &context) {
            Ok(value) => Err(format!("`{capability}` answered {value} instead of refusing").into()),
            Err(error) => Ok(error),
        }
    }

    #[test]
    fn mcp_list_answers_with_four_fields_and_no_schema() -> TestResult {
        let root = TempDir::new("mcp-list")?;
        let (mcp, _sent) = denying(&root, vec![info_result(), tools_result()])?;
        let answer = invoke(&mcp, LIST, json!({}))?;

        let tools = answer["tools"]
            .as_array()
            .ok_or("`mcp.list` must answer a `tools` array")?;
        assert_eq!(tools.len(), 2, "{answer}");
        for tool in tools {
            let fields: Vec<&String> = tool
                .as_object()
                .ok_or("a catalog entry is an object")?
                .keys()
                .collect();
            assert_eq!(
                fields,
                ["description", "destructive", "name", "server"],
                "the catalog renders four fields and no fifth: {tool}"
            );
        }
        // The schema's own property name is the canary: a schema that reached the
        // catalog would carry it, and `inputSchema` is what the client would have
        // rendered it under.
        let text = answer.to_string();
        for absent in ["inputSchema", "additionalProperties", "properties"] {
            assert!(
                !text.contains(absent),
                "the catalog carries no schema, and `{absent}` reached it: {text}"
            );
        }
        assert_eq!(answer["tools"][0]["destructive"], false);
        assert_eq!(
            answer["tools"][1]["destructive"], true,
            "a tool that declares no annotation is destructive"
        );
        Ok(())
    }

    #[test]
    fn mcp_list_narrows_to_one_server_and_refuses_a_name_it_does_not_hold() -> TestResult {
        let root = TempDir::new("mcp-list-server")?;
        let (mcp, _sent) = denying(&root, vec![info_result(), tools_result()])?;
        let answer = invoke(&mcp, LIST, json!({"server": "notes"}))?;
        let tools = answer["tools"]
            .as_array()
            .ok_or("`mcp.list` must answer a `tools` array")?;
        assert_eq!(tools.len(), 2, "{answer}");
        // The `Some(name)` branch answers the same four fields the unfiltered
        // one does: a schema added here alone would otherwise go unnoticed.
        for tool in tools {
            let fields: Vec<&String> = tool
                .as_object()
                .ok_or("a catalog entry is an object")?
                .keys()
                .collect();
            assert_eq!(
                fields,
                ["description", "destructive", "name", "server"],
                "a narrowed catalog entry renders four fields and no fifth: {tool}"
            );
        }

        let error = refused(&mcp, LIST, json!({"server": "note"}))?;
        assert_eq!(error.code, ErrorCode::ToolUnknown);
        assert_eq!(
            error.details["closest"],
            json!(["notes"]),
            "a misspelled server names the one it is nearest: {}",
            error.details
        );
        Ok(())
    }

    #[test]
    fn mcp_search_finds_a_tool_by_its_description() -> TestResult {
        let root = TempDir::new("mcp-search")?;
        let (mcp, _sent) = denying(&root, vec![info_result(), tools_result()])?;
        let answer = invoke(&mcp, SEARCH, json!({"query": "vault"}))?;
        let tools = answer["tools"]
            .as_array()
            .ok_or("`mcp.search` must answer a `tools` array")?;
        assert_eq!(tools.len(), 1, "{answer}");
        assert_eq!(tools[0]["name"], "write_note");
        assert!(
            !answer.to_string().contains("inputSchema"),
            "a search result carries no schema: {answer}"
        );
        Ok(())
    }

    #[test]
    fn mcp_schema_loads_exactly_the_tool_that_was_chosen() -> TestResult {
        let root = TempDir::new("mcp-schema")?;
        let (mcp, _sent) = denying(&root, vec![info_result(), tools_result()])?;
        let answer = invoke(&mcp, SCHEMA, json!({"server": "notes", "tool": "echo"}))?;
        assert_eq!(answer["server"], "notes");
        assert_eq!(answer["tool"], "echo");
        assert_eq!(
            answer["schema"]["required"],
            json!(["text"]),
            "the schema is the tool's own: {answer}"
        );
        Ok(())
    }

    #[test]
    fn mcp_schema_an_undiscovered_tool_names_the_closest_matches() -> TestResult {
        let root = TempDir::new("mcp-schema-unknown")?;
        let (mcp, _sent) = denying(&root, vec![info_result(), tools_result()])?;
        let error = refused(&mcp, SCHEMA, json!({"server": "notes", "tool": "ech"}))?;
        assert_eq!(error.code, ErrorCode::ToolUnknown);
        let closest = error.details["closest"]
            .as_array()
            .ok_or("a refusal carries `closest`")?;
        assert!(
            closest.iter().any(|name| name == "echo"),
            "the nearest tool is named: {}",
            error.details
        );
        Ok(())
    }

    #[test]
    fn mcp_call_answers_with_the_servers_result_and_records_one_line() -> TestResult {
        let root = TempDir::new("mcp-call")?;
        let answer = json!({"content": [{"type": "text", "text": "ok"}], "isError": false});
        let gate: Arc<dyn Gate> = Arc::new(allowing(&root, "notes/echo")?);
        let (mcp, sent) = surface(gate, vec![info_result(), tools_result(), answer.clone()])?;

        let value = invoke(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"text": "hi"}}),
        )?;
        assert_eq!(value, answer, "the server's result is returned unchanged");
        assert!(
            lock(&sent).iter().any(|method| method == "tools/call"),
            "the call reached the transport: {:?}",
            lock(&sent)
        );

        let lines = mcp.audit();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].server(), "notes");
        assert_eq!(lines[0].tool(), "echo");
        assert_eq!(lines[0].outcome(), CallOutcome::Answered);
        assert_eq!(lines[0].code(), None);
        let line = lines[0].to_value();
        assert_eq!(line["action"], "mcp.call");
        assert_eq!(line["server"], "notes");
        assert_eq!(line["tool"], "echo");
        assert_eq!(line["outcome"], "answered");
        assert!(
            !line.to_string().contains("\"hi\""),
            "the audit line holds no argument: {line}"
        );
        assert_eq!(mcp.drain_audit().len(), 1);
        assert!(mcp.audit().is_empty(), "the drain emptied the record");
        Ok(())
    }

    #[test]
    fn mcp_call_a_denied_tool_never_reaches_the_transport_and_is_audited() -> TestResult {
        let root = TempDir::new("mcp-call-denied")?;
        let answer = json!({"content": [], "isError": false});
        let (mcp, sent) = denying(&root, vec![info_result(), tools_result(), answer])?;

        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "write_note", "arguments": {}}),
        )?;
        assert_eq!(
            error.code,
            ErrorCode::PermissionDenied,
            "the class default of `mcp.call` is deny: {}",
            error.message
        );
        assert_eq!(
            error.details["transport"]["kind"], "http",
            "the refusal names the transport: {}",
            error.details
        );
        assert!(
            !lock(&sent).iter().any(|method| method == "tools/call"),
            "a denied call is never sent: {:?}",
            lock(&sent)
        );
        let lines = mcp.audit();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].outcome(), CallOutcome::Refused);
        assert_eq!(lines[0].code(), Some(ErrorCode::PermissionDenied));
        Ok(())
    }

    #[test]
    fn mcp_call_an_unknown_tool_names_the_closest_matches() -> TestResult {
        let root = TempDir::new("mcp-call-unknown")?;
        let gate: Arc<dyn Gate> = Arc::new(allowing(&root, "notes/echo")?);
        let (mcp, _sent) = surface(gate, vec![info_result(), tools_result()])?;
        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "ech", "arguments": {}}),
        )?;
        assert_eq!(error.code, ErrorCode::ToolUnknown);
        assert_eq!(
            error.details["closest"],
            json!(["echo"]),
            "the refusal names the nearest tool: {}",
            error.details
        );
        assert_eq!(error.details["tool"], "ech");
        Ok(())
    }

    #[test]
    fn mcp_call_missing_a_required_argument_is_refused_before_it_is_sent() -> TestResult {
        let root = TempDir::new("mcp-call-required")?;
        let gate: Arc<dyn Gate> = Arc::new(allowing(&root, "notes/echo")?);
        let (mcp, sent) = surface(gate, vec![info_result(), tools_result()])?;
        let before = lock(&sent).len();

        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"other": "x"}}),
        )?;
        assert_eq!(error.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(error.details["missing"], "text", "{}", error.details);
        assert_eq!(
            lock(&sent).len(),
            before,
            "a refused argument set sends nothing: {:?}",
            lock(&sent)
        );
        Ok(())
    }

    #[test]
    fn mcp_call_refuses_an_argument_the_schema_does_not_name() -> TestResult {
        let root = TempDir::new("mcp-call-unexpected")?;
        let gate: Arc<dyn Gate> = Arc::new(allowing(&root, "notes/echo")?);
        let (mcp, _sent) = surface(gate, vec![info_result(), tools_result()])?;
        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"text": "a", "extra": 1}}),
        )?;
        assert_eq!(error.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(error.details["unexpected"], "extra", "{}", error.details);
        Ok(())
    }

    #[test]
    fn mcp_the_gate_maps_the_brokers_answer_and_what_it_rests_on() -> TestResult {
        let root = TempDir::new("mcp-gate")?;
        let gate = allowing(&root, "notes/echo")?;
        let allowed = gate.decide(&McpCall::new("notes", "echo", false));
        assert_eq!(allowed.decision(), McpDecision::Allow);
        assert_eq!(
            allowed.basis(),
            Basis::Rule,
            "an exact rule is what allowed it, not the class default"
        );

        let denied = BrokerGate::new(Broker::new(root.path())?)
            .decide(&McpCall::new("notes", "echo", false));
        assert_eq!(denied.decision(), McpDecision::Deny);
        assert_eq!(
            denied.basis(),
            Basis::Default,
            "no rule matched, so the class default answered"
        );
        Ok(())
    }

    #[test]
    fn mcp_an_expired_grant_is_denied() -> TestResult {
        let root = TempDir::new("mcp-grant-expired")?;
        let resource = Resource::Mcp(McpTarget::parse("notes/echo")?);
        // Valid until instant 5; the workspace decides at instant 10.
        let grant = Grant::once(automata_permissions::Action::McpCall, &resource, 0, 5);
        let workspace = workspace_asking(&root, grant, 10, Consumed::none())?;
        let mcp = Mcp::for_workspace(&workspace);
        let answer = json!({"content": [], "isError": false});
        let (transport, sent) =
            Scripted::pair("notes", vec![info_result(), tools_result(), answer]);
        mcp.attach(Route::Http, transport)?;

        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"text": "hi"}}),
        )?;
        assert_eq!(
            error.code,
            ErrorCode::PermissionDenied,
            "an expired grant releases nothing, so the ask has nobody to answer it: {}",
            error.message
        );
        assert!(
            !lock(&sent).iter().any(|method| method == "tools/call"),
            "an expired grant must not reach the transport: {:?}",
            lock(&sent)
        );
        Ok(())
    }

    #[test]
    fn mcp_a_spent_once_grant_is_denied() -> TestResult {
        let root = TempDir::new("mcp-grant-spent")?;
        let resource = Resource::Mcp(McpTarget::parse("notes/echo")?);
        let grant = Grant::once(
            automata_permissions::Action::McpCall,
            &resource,
            1_000,
            60_000,
        );
        let workspace = workspace_asking(&root, grant.clone(), 1_000, Consumed::of([grant.id()]))?;
        let mcp = Mcp::for_workspace(&workspace);
        let answer = json!({"content": [], "isError": false});
        let (transport, sent) =
            Scripted::pair("notes", vec![info_result(), tools_result(), answer]);
        mcp.attach(Route::Http, transport)?;

        let error = refused(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"text": "hi"}}),
        )?;
        assert_eq!(
            error.code,
            ErrorCode::PermissionDenied,
            "a spent once-grant releases nothing: {}",
            error.message
        );
        assert!(
            !lock(&sent).iter().any(|method| method == "tools/call"),
            "a spent once-grant must not reach the transport: {:?}",
            lock(&sent)
        );
        Ok(())
    }

    #[test]
    fn mcp_the_audit_bound_drops_the_oldest_and_counts_one() -> TestResult {
        let root = TempDir::new("mcp-audit-bound")?;
        let gate: Arc<dyn Gate> = Arc::new(BrokerGate::new(Broker::new(root.path())?));
        let mcp = Mcp::new(gate);
        for index in 0..=AUDIT_LINES {
            mcp.record("notes", &format!("tool-{index}"), None);
        }

        assert_eq!(mcp.audit().len(), AUDIT_LINES, "the bound holds the record");
        assert_eq!(
            mcp.audit_dropped(),
            1,
            "exactly one line was dropped and it was counted"
        );
        assert_eq!(
            mcp.audit()[0].tool(),
            "tool-1",
            "the oldest line was the one dropped"
        );
        Ok(())
    }

    #[test]
    fn mcp_a_missing_credential_is_a_refusal_that_names_the_key() -> TestResult {
        let root = TempDir::new("mcp-secret")?;
        let missing = SecretStore::new(
            Secrets::new().with_file(CredentialsFile::at(root.join("credentials.toml"))),
        );
        let Err(refusal) = missing.resolve("mcp.notes") else {
            return Err("a key no source holds was resolved".into());
        };
        assert!(
            matches!(refusal, SecretRefusal::Missing { .. }),
            "a key no source holds is Missing, not Unreadable: {refusal}"
        );
        assert!(refusal.to_string().contains("mcp.notes"), "{refusal}");

        // A credentials file that holds the key resolves it, and the value never
        // prints: the two halves of the seam in one test.
        let path = root.join("credentials.toml");
        std::fs::write(&path, "mcp.notes = \"tok-canary-4f5e6d7c\"\n")?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o600);
        std::fs::set_permissions(&path, permissions)?;
        let held = SecretStore::new(Secrets::new().with_file(CredentialsFile::at(&path)));
        let secret = held
            .resolve("mcp.notes")
            .map_err(|refusal| format!("a key the file holds was refused: {refusal}"))?;
        assert_eq!(secret.expose(), "tok-canary-4f5e6d7c");
        assert!(
            !format!("{secret:?}").contains("canary"),
            "the resolved value never prints"
        );
        Ok(())
    }

    /// A stand-in MCP server: it answers `initialize`, `tools/list`, `tools/call`
    /// and `ping`, one JSON object per line, and writes a banner to stderr so the
    /// artifact has something in it.
    fn stand_in(directory: &std::path::Path, tools: &Value) -> std::io::Result<std::path::PathBuf> {
        let tools_path = directory.join("tools.json");
        std::fs::write(&tools_path, serde_json::to_string(tools)?)?;
        let path = directory.join("server.py");
        std::fs::write(
            &path,
            format!(
                r#"import json
import sys

with open({tools:?}) as handle:
    tools = json.load(handle)

sys.stderr.write("stand-in started\n")
sys.stderr.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    ident = message.get("id")
    result = None
    if method == "initialize":
        result = {{
            "protocolVersion": {version:?},
            "capabilities": {{"tools": {{}}}},
            "serverInfo": {{"name": "stand-in", "version": "0.1.0"}},
        }}
    elif method == "tools/list":
        result = {{"tools": tools}}
    elif method == "tools/call":
        result = {{"content": [{{"type": "text", "text": "ok"}}], "isError": False}}
    elif method == "ping":
        result = {{}}
    if ident is None:
        continue
    if result is None:
        answer = {{"jsonrpc": "2.0", "id": ident, "error": {{"code": -32601, "message": "method not found"}}}}
    else:
        answer = {{"jsonrpc": "2.0", "id": ident, "result": result}}
    print(json.dumps(answer), flush=True)
"#,
                tools = tools_path.to_string_lossy(),
                version = PROTOCOL_VERSION,
            ),
        )?;
        Ok(path)
    }

    /// The python 3 the stand-in runs under, by absolute path so the child needs
    /// no `PATH`.
    fn python() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        ["/usr/bin/python3", "/usr/local/bin/python3", "/bin/python3"]
            .into_iter()
            .map(std::path::PathBuf::from)
            .find(|path| path.is_file())
            .ok_or_else(|| "no python3 to run the stand-in".into())
    }

    #[test]
    fn mcp_call_reaches_a_stdio_server_and_names_its_stderr_artifact() -> TestResult {
        let root = TempDir::new("mcp-stdio")?;
        let launcher = automata_mcp::Launcher::at(automata_testkit::executable::install(
            root.path(),
            "automata-sandbox-exec",
            "#!/bin/sh\n\
             while [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n\
             [ \"$#\" -gt 0 ] && shift\n\
             exec \"$@\"\n",
        )?)?;
        let server = stand_in(root.path(), &tools_result()["tools"])?;
        let stderr = root.join("notes.stderr.log");
        let spec = automata_mcp::ChildSpec::new(
            "notes",
            &launcher,
            vec![
                std::ffi::OsString::from("--net"),
                std::ffi::OsString::from("off"),
                std::ffi::OsString::from("--"),
            ],
            python()?,
        )?
        .with_stderr(&stderr)
        .with_args(vec![server.into_os_string()]);
        let transport = automata_mcp::StdioTransport::spawn(&spec)?;

        let gate: Arc<dyn Gate> = Arc::new(allowing(&root, "notes/echo")?);
        let mcp = Mcp::new(gate);
        mcp.attach(
            Route::Stdio {
                stderr: stderr.clone(),
            },
            Box::new(transport),
        )?;

        let value = invoke(
            &mcp,
            CALL,
            json!({"server": "notes", "tool": "echo", "arguments": {"text": "hi"}}),
        )?;
        assert_eq!(value["isError"], false, "{value}");

        // The artifact exists because `ChildSpec` refuses to start a child without
        // one, and the refusal names it, which is what a caller reads after a
        // server dies.
        assert!(
            std::fs::read_to_string(&stderr)?.contains("stand-in started"),
            "the stderr artifact holds the server's own diagnostics"
        );
        let error = refused(&mcp, SCHEMA, json!({"server": "notes", "tool": "ech"}))?;
        assert_eq!(
            error.details["transport"]["kind"], "stdio",
            "{}",
            error.details
        );
        assert_eq!(
            error.details["transport"]["stderr"],
            stderr.display().to_string(),
            "the refusal names the artifact to read: {}",
            error.details
        );
        Ok(())
    }
}
