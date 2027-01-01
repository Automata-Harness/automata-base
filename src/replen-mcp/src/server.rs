//! The server half: what an external MCP client sees of this harness.
//!
//! `SPEC.md` 8 is the constraint: the first-party servers become crates, and
//! each "keeps an MCP adapter so external clients still work". The adapters
//! (`crate::replen_knowledge::mcp`, `crate::replen_lsp::mcp`, `crate::replen_research::mcp`) render the
//! `tools/list` and `tools/call` payloads from the schema table they already
//! own, and this module is what an external client talks to: the JSON-RPC
//! framing, the handshake, the method table, the permission question and the
//! audit line. It is the mirror of [`crate::replen_mcp::Client`] - the same protocol, read
//! from the other end - and it is written once, over [`Tools`], [`Resources`]
//! and [`Skills`], so a new surface is a provider and never a second server.
//!
//! ```text
//!   external client
//!        |
//!        +-- stdio: one JSON-RPC message per line -- Server::serve
//!        +-- streamable HTTP: one POST per message -- StreamableHttp::handle
//!                                                         |
//!                                            Server::handle (method table)
//!                                              |         |          |
//!                                          Tools     Resources    Skills
//!                                              \         |          /
//!                                               Gate  +  Audit
//! ```
//!
//! # The work lines, and where each one lands
//!
//! | work | where |
//! |---|---|
//! | tools: knowledge, vault read, graph query, plan read, skills list | [`Tools`]. The catalogue and the invocation are the adapter's; this module carries the entry as JSON and never interprets `inputSchema`, exactly as [`crate::replen_mcp::ToolIndex`] does on the client side. |
//! | resources: notes by URI, coverage cards, plan snapshots | [`Resources`], shipped as [`Notes`] (a real vault root, canonical and contained) and [`Generated`] (documents the host rendered: coverage cards, plan snapshots). |
//! | skills: SEP-2640 listing and reading | `skills/list`, `skills/get`, and `skill://<name>/SKILL.md` over [`Skills`]. The document is rendered from `SKILL.toml` by the provider (S5.11), in memory; this module never writes a `SKILL.md`, and [`Notes`] never lists one. |
//! | write tools are off by default; enabled ones are checked and audited | [`Server::with_writes`], [`Reach`], [`Audit`]. |
//! | stdio and streamable HTTP | [`Server::serve`] and [`StreamableHttp`]. |
//!
//! # The three properties, and where each one is enforced
//!
//! 1. **Write tools are opt-in.** A tool whose [`Reach`] is [`Reach::Write`] is
//!    absent from `tools/list` and refused by `tools/call` until
//!    [`Server::with_writes`] says otherwise. The refusal is a typed code,
//!    `mcp.writes_disabled`, and it is audited like every other attempt: a
//!    client that calls a tool it cannot see is a fact worth recording.
//! 2. **Every exposed tool is permission checked.** [`Server`] takes a
//!    [`Gate`] and there is no constructor without one. `tools/call` asks it
//!    with the same [`Call`] the client half asks of an external server -
//!    `mcp.call` with resource `<server>/<tool>` - and a verdict that is not
//!    `allow` never reaches [`Tools::invoke`]. The question is asked once per
//!    call, and the audit line records the answer and what it rested on.
//! 3. **A resource cannot escape its root.** [`Notes`] normalizes every URI path
//!    with [`crate::replen_permissions::PathResource`], which resolves symlinks and then
//!    checks containment, and refuses a written `..` before it resolves
//!    anything; it then asks [`crate::replen_permissions::PathResource::require_single_name`]
//!    whether the file it reached has another directory entry, because a name
//!    is not an inode and a hardlink reads another tree's bytes under this
//!    root's name. A `skill://` URI names a skill the [`Skills`] provider listed,
//!    and a [`Generated`] document is one the host put in a map; neither is a
//!    filesystem path, so neither can climb.
//!
//! # `ask` is a refusal here, and says so
//!
//! MCP gives a server no synchronous way to ask a human: elicitation is a
//! server-initiated *request*, and this server advertises no such capability,
//! so a call that returned `ask` from the gate would be a call that waits for
//! an answer nobody can send. It is therefore refused with `mcp.needs_question`,
//! which says a human must answer rather than that the policy said no, and the
//! audit line carries the verdict's `ask`. [`Gate::decide`] is still the only
//! source of that answer: [`crate::replen_mcp::Verdict::for_call`] raises an
//! allow-from-silence to `ask` for a destructive tool before this module looks
//! at it, so a write tool is never released by a gate with no opinion.
//!
//! # The socket is not here
//!
//! This crate opens no socket. [`Server::serve`] moves messages over a reader
//! and a writer the daemon already owns (a child's pipes), and
//! [`StreamableHttp::handle`] is a pure function from one request to one
//! response that the daemon's HTTP listener calls. That is the same seam the
//! client half has in [`crate::replen_mcp::Exchange`]: the transport is bytes, the policy
//! and the listener belong to the host, and a test drives both without binding
//! a port or starting a process.
//!
//! Streamable HTTP here is the one-POST-per-message shape MCP defines. The
//! server offers no server-initiated SSE stream - it sends no requests, so
//! there is nothing to stream - and answers `GET` with `405` and an `Allow`
//! header rather than holding a connection open for messages that will never
//! come. An optional session id is a **value the caller supplies**
//! ([`StreamableHttp::with_session`]), never a value this module mints: an id
//! generated from a clock or a random source inside a handler is the thing the
//! determinism boundary forbids, and the daemon that owns the session table is
//! the party that can name a session.
//!
//! # What this module does not do
//!
//! It does not validate a tool's arguments: the `inputSchema` it carries is the
//! adapter's, and a second validator here would be a second answer to "is this
//! call valid" (`crate::replen_tools::mcp` already owns the client-side subset). It does
//! not read the vault's policy: a note read is a read of a document whose
//! containment is enforced here, and the `vault.read` question belongs to
//! `replen-vault`'s broker on the path the host wires. And it does not render a
//! skill: `SKILL.toml` is `replen-skills`'s, its `Catalog` is the one reader, and
//! the Markdown a client sees is the string [`Skills::get`] returns.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::replen_mcp::gate::{Call, Decision, Gate, Verdict};
use crate::replen_mcp::line::{LineError, MAX_LINE_BYTES, read_line, write_line};
use crate::replen_mcp::message::{Message, Outcome, PROTOCOL_VERSION, ParseError, RpcError};

/// The name this server reports in the handshake, and the server half of every
/// permission resource (`replen/<tool>`).
pub const SERVER_NAME: &str = "replen";

/// The scheme a vault note is addressed by: `vault://<path under the root>`.
pub const VAULT_URI: &str = "vault://";

/// The scheme a skill is addressed by: `skill://<name>/SKILL.md`.
pub const SKILL_URI: &str = "skill://";

/// The one file name a `skill://` resource may carry.
///
/// A skill is a directory in `SKILL.toml`'s world, and the Markdown a client
/// sees is rendered, not stored. The resource therefore has exactly one path
/// segment that can be read, and naming another is a refusal rather than a
/// directory listing.
pub const SKILL_FILE: &str = "SKILL.md";

/// The largest document one resource may return: one mebibyte.
///
/// A note larger than this belongs in an artifact with a path and a digest, the
/// same rule [`crate::replen_mcp::line::MAX_LINE_BYTES`] states for a frame.
pub const MAX_RESOURCE_BYTES: usize = 1 << 20;

/// The most resources one `resources/list` answer carries.
///
/// A vault larger than this is truncated after sorting by URI, so the answer is
/// deterministic and a client reads the rest by URI. An unbounded list is how
/// one answer becomes a frame past [`MAX_LINE_BYTES`].
pub const MAX_RESOURCES: usize = 4096;

/// The deepest directory [`Notes`] descends: a guard against a symlink cycle a
/// provider would otherwise walk forever.
const MAX_DEPTH: usize = 32;

// JSON-RPC's reserved range, plus MCP's resource-not-found code.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const SERVER_ERROR: i64 = -32000;
const RESOURCE_NOT_FOUND: i64 = -32002;

// ---------------------------------------------------------------- refusals

/// A refusal a provider produces, with the code a caller branches on.
///
/// It is not a permission decision: a [`Verdict`] says whether an action is
/// allowed, and this says the resource, the tool or the skill could not be
/// served at all. The codes are the associated constants, so a provider and a
/// test compare the same value rather than the same spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    code: &'static str,
    reason: String,
}

impl Refusal {
    /// The tool's catalogue entry is malformed (a host bug, not a client's).
    pub const MALFORMED: &'static str = "tool.malformed";
    /// The URI is not one a scheme this server serves defines.
    pub const MALFORMED_URI: &'static str = "resource.malformed";
    /// No provider has that tool, resource or skill.
    pub const UNKNOWN: &'static str = "resource.unknown";
    /// The path resolves outside the root its provider was built for, or is one
    /// file another directory entry also reaches, so its bytes belong to a name
    /// the root does not hold.
    pub const ESCAPE: &'static str = "resource.escape";
    /// The document is larger than [`MAX_RESOURCE_BYTES`].
    pub const TOO_LARGE: &'static str = "resource.too_large";
    /// The document exists but could not be read.
    pub const UNREADABLE: &'static str = "resource.unreadable";
    /// The provider was asked for something it cannot serve for another reason.
    pub const FAILED: &'static str = "tool.failed";

    /// A refusal with its code and the reason a client reads.
    #[must_use]
    pub fn new(code: &'static str, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    /// The code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code
    }

    /// The reason, in the provider's words.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.reason)
    }
}

impl std::error::Error for Refusal {}

// -------------------------------------------------------------------- tools

/// Whether a tool reads or writes.
///
/// The classification is the adapter's, not the schema's: an MCP annotation
/// marks a tool destructive-or-not, and "not destructive" is not "read-only"
/// (an append is neither). A write tool is what [`Server::with_writes`] gates,
/// and it is always asked of the permission broker as destructive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// The tool answers a question and changes nothing.
    Read,
    /// The tool may change something, and is off until the server says on.
    Write,
}

impl Reach {
    /// Whether the tool may change something.
    #[must_use]
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Write)
    }

    /// The word an audit line carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// One tool, as the server lists and calls it.
///
/// The `entry` is the rendered `tools/list` object the adapter produced - `name`,
/// `description` and `inputSchema`, and anything else the adapter chose to
/// include. This module carries it byte for byte and never reads `inputSchema`:
/// the typed declaration stays in `replen-bridge`, and a second interpretation here
/// would be the third declaration the crate documentation warns against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    entry: Value,
    name: String,
    reach: Reach,
}

impl Tool {
    /// A tool from the three fields MCP defines.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        reach: Reach,
    ) -> Self {
        let name = name.into();
        let mut entry = json!({
            "name": name,
            "description": description.into(),
            "inputSchema": Value::Null,
        });
        entry["inputSchema"] = input_schema;
        Self { entry, name, reach }
    }

    /// A tool from an entry an adapter already rendered.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::MALFORMED`] when the entry has no `name`, or the name
    /// is not a non-empty string. The rest of the object is kept unchanged,
    /// including members this crate does not know.
    pub fn from_entry(entry: &Value, reach: Reach) -> Result<Self, Refusal> {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                Refusal::new(Refusal::MALFORMED, "a `tools/list` entry has no `name`")
            })?;
        Ok(Self {
            entry: entry.clone(),
            name: name.to_owned(),
            reach,
        })
    }

    /// The name this tool is called by.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the tool reads or writes.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        self.reach
    }

    /// The `tools/list` object, exactly as the adapter rendered it.
    #[must_use]
    pub const fn entry(&self) -> &Value {
        &self.entry
    }
}

/// The tools a host exposes to an external client.
///
/// `catalog` is a projection of the adapter's schema table, and `invoke` is the
/// single door to the implementation - the same shape `crate::replen_knowledge::mcp`
/// already has, so registering a crate is a thin adapter and not a second
/// surface. A provider is `Send + Sync` because one server answers many
/// connections, and `invoke` takes `&self` because a provider that must mutate
/// owns its interior mutability; a second lock in the server would serialize
/// every tool behind every connection.
pub trait Tools: Send + Sync {
    /// Every tool this provider offers.
    fn catalog(&self) -> Vec<Tool>;

    /// Invoke one tool.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] when the tool cannot answer. The refusal reaches
    /// the client inside the `tools/call` result with `isError` set, which is
    /// MCP's rule for a tool that ran and failed; a permission refusal never
    /// gets here.
    fn invoke(&self, tool: &str, arguments: &Value) -> Result<Value, Refusal>;
}

// ---------------------------------------------------------------- resources

/// One resource, as `resources/list` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    uri: String,
    name: String,
    mime_type: String,
}

impl Resource {
    /// A resource with the URI a client reads it by.
    #[must_use]
    pub fn new(
        uri: impl Into<String>,
        name: impl Into<String>,
        mime_type: impl Into<String>,
    ) -> Self {
        Self {
            uri: uri.into(),
            name: name.into(),
            mime_type: mime_type.into(),
        }
    }

    /// The URI.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// The human-readable name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The MIME type of the body.
    #[must_use]
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }

    fn entry(&self) -> Value {
        json!({
            "uri": self.uri,
            "name": self.name,
            "mimeType": self.mime_type,
        })
    }
}

/// What `resources/read` answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    text: String,
    mime_type: String,
}

impl Document {
    /// A document and the type of its body.
    #[must_use]
    pub fn new(text: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            mime_type: mime_type.into(),
        }
    }

    /// The body.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The type of the body.
    #[must_use]
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }
}

/// A provider of resources by URI.
///
/// `read` must return [`Refusal::UNKNOWN`] for a URI it does not serve, and any
/// other code for a URI it owns and refuses; the server uses that distinction to
/// stop at the first provider that owns the URI instead of asking every one.
pub trait Resources: Send + Sync {
    /// Every resource this provider offers.
    fn list(&self) -> Vec<Resource>;

    /// Read one resource.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UNKNOWN`] when this provider does not serve `uri`, and
    /// a more specific code when it serves the URI and refuses to read it.
    fn read(&self, uri: &str) -> Result<Document, Refusal>;
}

// ------------------------------------------------------------------- skills

/// One skill, as `skills/list` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    name: String,
    description: String,
}

impl Skill {
    /// A skill with the one-sentence description its declaration carries.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
        }
    }

    /// The name, a slug.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    fn entry(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
        })
    }
}

/// One skill, read.
///
/// `document` is the Markdown a `skill://<name>/SKILL.md` read returns and
/// `skills/get` carries. It is rendered from `SKILL.toml` by the provider, in
/// memory, with generated frontmatter; this module stores nothing and writes
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDocument {
    name: String,
    description: String,
    document: String,
}

impl SkillDocument {
    /// A rendered skill document.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        document: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            document: document.into(),
        }
    }

    /// The skill's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The skill's description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The rendered Markdown.
    #[must_use]
    pub fn document(&self) -> &str {
        &self.document
    }
}

/// The skills a host exposes over SEP-2640.
pub trait Skills: Send + Sync {
    /// Every skill the catalog holds, in catalog order.
    fn list(&self) -> Vec<Skill>;

    /// Read one skill, rendered.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::UNKNOWN`] when this provider has no skill by that
    /// name, and another code when it has one it cannot render.
    fn get(&self, name: &str) -> Result<SkillDocument, Refusal>;
}

// -------------------------------------------------------------------- audit

/// How one served call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    /// The gate allowed it and the tool answered.
    Allowed,
    /// The gate denied it.
    Denied,
    /// A human must answer first, and this server cannot ask.
    Question,
    /// The tool ran and refused.
    Failed,
    /// The tool is a write tool and writes are off.
    Disabled,
}

impl Served {
    /// The word an audit sink records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Question => "question",
            Self::Failed => "failed",
            Self::Disabled => "disabled",
        }
    }
}

/// One line a served tool call writes to the audit sink.
///
/// It names the tool, its reach, how the call ended and - when a gate answered -
/// the verdict and what it rested on. It never holds the arguments: an argument
/// is caller-supplied text that can carry a token, and a record of what was
/// called is not a record of what was said. The resource a reader needs
/// (`<server>/<tool>`) is the tool's name beside [`SERVER_NAME`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audited {
    tool: String,
    reach: Reach,
    served: Served,
    verdict: Option<Verdict>,
    code: Option<&'static str>,
}

impl Audited {
    fn new(
        tool: &str,
        reach: Reach,
        served: Served,
        verdict: Option<Verdict>,
        code: Option<&'static str>,
    ) -> Self {
        Self {
            tool: tool.to_owned(),
            reach,
            served,
            verdict,
            code,
        }
    }

    /// The tool that was called.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whether the tool reads or writes.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        self.reach
    }

    /// How the call ended.
    #[must_use]
    pub const fn served(&self) -> Served {
        self.served
    }

    /// The gate's answer, when a gate was asked.
    #[must_use]
    pub const fn verdict(&self) -> Option<Verdict> {
        self.verdict
    }

    /// The typed code the client was given, when the call did not run.
    #[must_use]
    pub const fn code(&self) -> Option<&'static str> {
        self.code
    }
}

/// Where a served call's one line goes.
///
/// The sink is `&self` and `Send + Sync`, so a daemon's event writer is one
/// implementation shared by every connection. [`NoAudit`] is the sink a server
/// starts with; a host that wants the line binds one.
pub trait Audit: Send + Sync {
    /// Record one served call.
    fn record(&self, record: &Audited);
}

/// A sink that discards: the default, and what a test uses when it does not
/// count calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAudit;

impl Audit for NoAudit {
    fn record(&self, _record: &Audited) {}
}

// ------------------------------------------------------------------- vault

/// The vault's notes, addressed by `vault://<path under the root>`.
///
/// The root is canonicalized once, at construction, and every read is normalized
/// with [`crate::replen_permissions::PathResource`]: a written `..` is refused before
/// anything is resolved, a symlink is resolved before containment is checked, and
/// a link that leaves the root reads as what it points at - outside - and is
/// refused. The resolved path is then checked with
/// [`crate::replen_permissions::PathResource::require_single_name`]: a regular file another
/// directory entry reaches is one inode under two names, and a read of it would
/// answer the other name's bytes, so it is refused as an escape. The read is
/// bounded by [`MAX_RESOURCE_BYTES`].
///
/// # Permissions
///
/// This provider is a direct reader: it asks `replen-vault`'s broker nothing,
/// because it holds only a root. A host that wants the `vault.read` permission
/// question asked on this surface wraps [`Notes`] in a [`Resources`] provider
/// that asks its broker first and delegates here; the server passes every
/// `resources/read` to the providers it was given and makes no permission
/// decision of its own.
///
/// # Listing
///
/// `list` walks the root, skips symlinks and non-`.md` files, sorts by URI and
/// truncates at [`MAX_RESOURCES`]. A vault with a symlink cycle is walked no
/// deeper than the depth bound, and a directory that cannot be read is skipped
/// rather than failing the whole listing: one unreadable folder is not "the
/// vault is empty", and the empty answer is what the catalogue already says.
pub struct Notes {
    root: PathBuf,
}

impl Notes {
    /// A provider rooted at `root`.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] when `root` cannot be canonicalized or is not a
    /// directory. A root that is stored as written could be replaced by a
    /// symlink afterwards, and containment would then compare against a path
    /// that is no longer the tree a read reaches.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, Refusal> {
        let root = crate::replen_permissions::resource::canonical_root(root.as_ref()).map_err(
            |error| {
                Refusal::new(
                    Refusal::UNREADABLE,
                    format!("the vault root is not usable: {error}"),
                )
            },
        )?;
        Ok(Self { root })
    }

    /// The canonical root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Walk the root, deepest last, and collect `.md` files.
    fn notes(&self) -> Vec<Resource> {
        let mut found = Vec::new();
        let mut stack = vec![(self.root.clone(), 0_usize)];
        while let Some((directory, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
            entries.sort_by_key(std::fs::DirEntry::file_name);
            for entry in entries {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    stack.push((entry.path(), depth + 1));
                    continue;
                }
                // `file_type` reads the directory entry and does not follow a
                // link, so a symlink is neither a file nor a directory here: it
                // is not listed, and a read through one is normalized by path.
                if !kind.is_file() {
                    continue;
                }
                let path = entry.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
                    continue;
                }
                let Some(relative) = path.strip_prefix(&self.root).ok().and_then(Path::to_str)
                else {
                    continue;
                };
                let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
                found.push(Resource::new(
                    format!("{VAULT_URI}{relative}"),
                    relative,
                    "text/markdown",
                ));
            }
        }
        found.sort_by(|left, right| left.uri().cmp(right.uri()));
        found.truncate(MAX_RESOURCES);
        found
    }
}

impl Resources for Notes {
    fn list(&self) -> Vec<Resource> {
        self.notes()
    }

    fn read(&self, uri: &str) -> Result<Document, Refusal> {
        let Some(relative) = uri.strip_prefix(VAULT_URI) else {
            return Err(Refusal::new(
                Refusal::UNKNOWN,
                format!("`{uri}` is not a `{VAULT_URI}` URI"),
            ));
        };
        // The URI is not percent-decoded: `%2e%2e` names a file whose name is
        // that text, not a parent, and decoding it here would turn a literal
        // into a path the containment check then has to be told about.
        let path = crate::replen_permissions::PathResource::normalize(relative, &self.root)
            .map_err(|error| {
                let code = match error {
                    crate::replen_permissions::PermissionError::EscapesRoot { .. }
                    | crate::replen_permissions::PermissionError::ParentEscape { .. } => {
                        Refusal::ESCAPE
                    }
                    crate::replen_permissions::PermissionError::EmptyResource
                    | crate::replen_permissions::PermissionError::NulByte
                    | crate::replen_permissions::PermissionError::Unresolvable { .. } => {
                        Refusal::MALFORMED_URI
                    }
                    _ => Refusal::UNREADABLE,
                };
                Refusal::new(code, format!("`{uri}` is refused: {error}"))
            })?;
        // A name is not an inode, and `normalize` decides a name. A regular file
        // another directory entry reaches is one inode under two names, so the
        // read would answer the other name's bytes under this root's name; it is
        // refused as an escape rather than served. This is the permission
        // crate's one check, after containment, so a name that resolves outside
        // is still reported as an escape of its own.
        if let Err(ref error) = path.require_single_name() {
            let code = match error {
                crate::replen_permissions::PermissionError::Hardlinked { .. } => Refusal::ESCAPE,
                _ => Refusal::UNREADABLE,
            };
            return Err(Refusal::new(code, format!("`{uri}` is refused: {error}")));
        }
        let metadata = std::fs::metadata(path.absolute()).map_err(|error| {
            Refusal::new(
                Refusal::UNREADABLE,
                format!("`{uri}` cannot be read: {error}"),
            )
        })?;
        if !metadata.is_file() {
            return Err(Refusal::new(
                Refusal::UNREADABLE,
                format!("`{uri}` is not a file"),
            ));
        }
        if metadata.len() > MAX_RESOURCE_BYTES as u64 {
            return Err(Refusal::new(
                Refusal::TOO_LARGE,
                format!(
                    "`{uri}` is {} bytes, over the {MAX_RESOURCE_BYTES}-byte limit",
                    metadata.len()
                ),
            ));
        }
        // The read is bounded rather than measured and then trusted: a file
        // that grew between the metadata call and the open cannot outgrow the
        // cap, and the allocation stops one byte past it.
        let file = std::fs::File::open(path.absolute()).map_err(|error| {
            Refusal::new(
                Refusal::UNREADABLE,
                format!("`{uri}` cannot be opened: {error}"),
            )
        })?;
        let mut text = String::new();
        file.take(MAX_RESOURCE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|error| {
                Refusal::new(
                    Refusal::UNREADABLE,
                    format!("`{uri}` cannot be read as text: {error}"),
                )
            })?;
        if text.len() > MAX_RESOURCE_BYTES {
            return Err(Refusal::new(
                Refusal::TOO_LARGE,
                format!("`{uri}` is over the {MAX_RESOURCE_BYTES}-byte limit"),
            ));
        }
        Ok(Document::new(text, "text/markdown"))
    }
}

/// Documents the host generated rather than found: coverage cards, plan
/// snapshots, and anything else it rendered at request time.
///
/// This is a map, not a store: the host builds it from the crate that owns the
/// document, and the server serves exactly what it was given. A URI the map does
/// not hold is [`Refusal::UNKNOWN`], so the provider composes with [`Notes`] by
/// being asked in the same order and answering only for its own URIs.
#[derive(Debug, Clone, Default)]
pub struct Generated {
    entries: BTreeMap<String, (Resource, Document)>,
}

impl Generated {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one document.
    #[must_use]
    pub fn with(mut self, resource: Resource, document: Document) -> Self {
        self.entries
            .insert(resource.uri().to_owned(), (resource, document));
        self
    }
}

impl Resources for Generated {
    fn list(&self) -> Vec<Resource> {
        self.entries
            .values()
            .map(|(resource, _document)| resource.clone())
            .collect()
    }

    fn read(&self, uri: &str) -> Result<Document, Refusal> {
        self.entries
            .get(uri)
            .map(|(_resource, document)| document.clone())
            .ok_or_else(|| Refusal::new(Refusal::UNKNOWN, format!("no resource `{uri}`")))
    }
}

// ------------------------------------------------------------------ server

/// The MCP server: one method table over the three provider seams.
///
/// A server is built with a [`Gate`] and no constructor is without one. It is
/// mutable for exactly one reason - the handshake - and a host that answers many
/// connections holds it behind its own lock or builds one per connection, which
/// is the daemon's decision and not this type's.
/// Whether a server exposes write tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WriteAccess {
    /// Write tools are hidden.
    Disabled,
    /// Write tools are exposed.
    Enabled,
}

/// The MCP server over its provider seams and gate.
pub struct Server {
    name: String,
    tools: Vec<Arc<dyn Tools>>,
    resources: Vec<Arc<dyn Resources>>,
    skills: Vec<Arc<dyn Skills>>,
    gate: Arc<dyn Gate>,
    audit: Arc<dyn Audit>,
    writes: bool,
    initialized: bool,
}

impl Server {
    /// A server for `gate`, with no providers and no write tools.
    #[must_use]
    pub fn new(gate: Arc<dyn Gate>) -> Self {
        Self {
            name: SERVER_NAME.to_owned(),
            tools: Vec::new(),
            resources: Vec::new(),
            skills: Vec::new(),
            gate,
            audit: Arc::new(NoAudit),
            writes: false,
            initialized: false,
        }
    }

    /// Register a tool provider. Several compose in registration order, and the
    /// first provider to declare a name owns it.
    #[must_use]
    pub fn with_tools(mut self, tools: Arc<dyn Tools>) -> Self {
        self.tools.push(tools);
        self
    }

    /// Register a resource provider. A read stops at the first provider that
    /// owns the URI.
    #[must_use]
    pub fn with_resources(mut self, resources: Arc<dyn Resources>) -> Self {
        self.resources.push(resources);
        self
    }

    /// Register a skill provider. The first provider to list a name owns it.
    #[must_use]
    pub fn with_skills(mut self, skills: Arc<dyn Skills>) -> Self {
        self.skills.push(skills);
        self
    }

    /// Bind the sink a served call writes one line to.
    #[must_use]
    pub fn with_audit(mut self, audit: Arc<dyn Audit>) -> Self {
        self.audit = audit;
        self
    }

    /// Expose write tools. Off until this is called with `true`.
    /// Expose or hide write tools.
    #[must_use]
    pub const fn with_writes(mut self, access: WriteAccess) -> Self {
        self.writes = matches!(access, WriteAccess::Enabled);
        self
    }

    /// The name this server reports, and the server half of a permission
    /// resource.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether write tools are exposed.
    #[must_use]
    pub const fn writes(&self) -> bool {
        self.writes
    }

    /// The capabilities `initialize` advertises.
    ///
    /// All three are advertised because all three methods are implemented: an
    /// empty provider is an empty list, not an unimplemented method. Nothing
    /// else is advertised - no elicitation (this server never asks a human), no
    /// `resources/subscribe`, no `listChanged` - because a capability this
    /// server cannot honour would make the client wait for something that never
    /// arrives.
    #[must_use]
    pub fn capabilities(&self) -> Value {
        json!({
            "tools": {"listChanged": false},
            "resources": {"subscribe": false, "listChanged": false},
            "experimental": {"skills": {}},
        })
    }

    /// Answer one message, or `None` when it needs no reply.
    ///
    /// A request is answered with a response; a notification and a response are
    /// read and dropped. This server sends no request, so a client's response can
    /// only be to something this server did not ask, and JSON-RPC says to ignore
    /// it rather than answer a response with an error.
    #[must_use]
    pub fn handle(&mut self, message: &Message) -> Option<Message> {
        match message {
            Message::Request { id, method, params } => Some(Message::Response {
                id: id.clone(),
                outcome: self.request(method, params),
            }),
            Message::Notification { .. } | Message::Response { .. } => None,
        }
    }

    /// Serve a duplex stream: one JSON-RPC message per line, until end of input.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Line`] when a frame cannot be read or written. A
    /// frame that is not JSON is answered with `-32700` and serving continues: a
    /// broken message is the client's, and one bad frame does not end a session.
    pub fn serve(
        &mut self,
        mut reader: impl BufRead,
        mut writer: impl Write,
    ) -> Result<(), ServerError> {
        loop {
            let frame = match read_line(&mut reader, MAX_LINE_BYTES) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(()),
                Err(error) => return Err(ServerError::Line(error)),
            };
            if frame.trim().is_empty() {
                continue;
            }
            match Message::parse(&frame) {
                Ok(message) => {
                    if let Some(reply) = self.handle(&message) {
                        write_line(&mut writer, &reply.to_value().to_string())
                            .map_err(ServerError::Line)?;
                    }
                }
                Err(error) => {
                    let reply = parse_error_frame(&error);
                    write_line(&mut writer, &reply.to_string()).map_err(ServerError::Line)?;
                }
            }
        }
    }

    fn request(&mut self, method: &str, params: &Value) -> Outcome {
        if !self.initialized && method != "initialize" && method != "ping" {
            return Outcome::Err(rpc(
                INVALID_REQUEST,
                "this server has not been initialized",
                Some(json!({"code": "mcp.not_initialized"})),
            ));
        }
        match method {
            "initialize" => Outcome::Ok(self.initialize()),
            "ping" => Outcome::Ok(json!({})),
            "tools/list" => Outcome::Ok(self.tools_list()),
            "tools/call" => self.tools_call(params),
            "resources/list" => Outcome::Ok(self.resources_list()),
            "resources/read" => self.resources_read(params),
            "skills/list" => Outcome::Ok(self.skills_list()),
            "skills/get" => self.skills_get(params),
            other => Outcome::Err(rpc(
                METHOD_NOT_FOUND,
                &format!("this server has no method `{other}`"),
                None,
            )),
        }
    }

    fn initialize(&mut self) -> Value {
        // A repeated `initialize` is answered the same way rather than refused:
        // MCP allows one per session, and a second is a client's mistake that
        // costs nothing, where a refusal would end a connection over a message
        // the client can stop sending.
        self.initialized = true;
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": self.capabilities(),
            "serverInfo": {"name": self.name, "version": env!("CARGO_PKG_VERSION")},
            "instructions": "The harness's own tools, resources and skills. Every tool call is permission checked and recorded.",
        })
    }

    fn tools_list(&self) -> Value {
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for provider in &self.tools {
            for tool in provider.catalog() {
                // The first provider to declare a name owns it, visible or not:
                // a write tool hidden by `writes=false` keeps the name, so a
                // read provider declared later cannot surface a tool that
                // `find_tool` would still resolve to the hidden one.
                if !seen.insert(tool.name().to_owned()) {
                    continue;
                }
                if tool.reach().is_write() && !self.writes {
                    continue;
                }
                entries.push(tool.entry().clone());
            }
        }
        json!({"tools": entries})
    }

    fn tools_call(&self, params: &Value) -> Outcome {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Outcome::Err(rpc(
                INVALID_PARAMS,
                "`tools/call` needs a string `name`",
                None,
            ));
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(value @ Value::Object(_)) => value.clone(),
            Some(_) => {
                return Outcome::Err(rpc(
                    INVALID_PARAMS,
                    "`tools/call` `arguments` must be an object",
                    None,
                ));
            }
        };
        let Some((provider, tool)) = self.find_tool(name) else {
            return Outcome::Err(rpc(
                INVALID_PARAMS,
                &format!("this server has no tool `{name}`"),
                Some(json!({"code": "tool.unknown", "tool": name})),
            ));
        };
        self.attempt(&provider, &tool, &arguments)
    }

    /// The one path from a resolved tool to its answer: the write switch, the
    /// permission question, the invocation and the audit line.
    fn attempt(&self, provider: &Arc<dyn Tools>, tool: &Tool, arguments: &Value) -> Outcome {
        let name = tool.name();
        if tool.reach().is_write() && !self.writes {
            self.audit.record(&Audited::new(
                name,
                tool.reach(),
                Served::Disabled,
                None,
                Some("mcp.writes_disabled"),
            ));
            return Outcome::Err(rpc(
                SERVER_ERROR,
                &format!("`{name}` is a write tool and this server exposes no write tools"),
                Some(json!({"code": "mcp.writes_disabled", "tool": name})),
            ));
        }
        let call = Call::new(
            self.name.clone(),
            name,
            crate::replen_mcp::gate::Destructive::from(tool.reach().is_write()),
        );
        let verdict = self.gate.decide(&call).for_call(&call);
        match verdict.decision() {
            Decision::Allow => {}
            Decision::Deny => {
                self.audit.record(&Audited::new(
                    name,
                    tool.reach(),
                    Served::Denied,
                    Some(verdict),
                    Some("mcp.denied"),
                ));
                return Outcome::Err(rpc(
                    SERVER_ERROR,
                    &format!("`{name}` was refused: {verdict}"),
                    Some(json!({
                        "code": "mcp.denied",
                        "tool": name,
                        "decision": verdict.decision().to_string(),
                    })),
                ));
            }
        }
        match provider.invoke(name, arguments) {
            Ok(value) => {
                // The gate was asked and said `allow`; the allowed line keeps
                // that answer and its basis, so a reader can tell a rule from a
                // grant without reading the policy that produced it.
                self.audit.record(&Audited::new(
                    name,
                    tool.reach(),
                    Served::Allowed,
                    Some(verdict),
                    None,
                ));
                Outcome::Ok(json!({
                    "content": [{"type": "text", "text": value.to_string()}],
                    "structuredContent": value,
                    "isError": false,
                }))
            }
            Err(refusal) => {
                self.audit.record(&Audited::new(
                    name,
                    tool.reach(),
                    Served::Failed,
                    None,
                    Some(refusal.code()),
                ));
                Outcome::Ok(json!({
                    "content": [{"type": "text", "text": refusal.to_string()}],
                    "structuredContent": {"code": refusal.code(), "reason": refusal.reason()},
                    "isError": true,
                }))
            }
        }
    }

    fn find_tool(&self, name: &str) -> Option<(Arc<dyn Tools>, Tool)> {
        for provider in &self.tools {
            if let Some(tool) = provider
                .catalog()
                .into_iter()
                .find(|tool| tool.name() == name)
            {
                return Some((Arc::clone(provider), tool));
            }
        }
        None
    }

    fn resources_list(&self) -> Value {
        let mut entries: BTreeMap<String, Value> = BTreeMap::new();
        for provider in &self.resources {
            for resource in provider.list() {
                entries
                    .entry(resource.uri().to_owned())
                    .or_insert_with(|| resource.entry());
            }
        }
        for skill in self.skill_list() {
            let uri = skill_uri(skill.name());
            entries.entry(uri.clone()).or_insert_with(|| {
                Resource::new(uri, format!("{} (skill)", skill.name()), "text/markdown").entry()
            });
        }
        // The bound is the answer's, not one provider's: two providers of
        // `MAX_RESOURCES` each would otherwise make one `resources/list` frame
        // past the cap the constant names. The map is ordered by URI, so the
        // truncation is deterministic.
        let resources: Vec<Value> = entries.into_values().take(MAX_RESOURCES).collect();
        json!({"resources": resources})
    }

    fn resources_read(&self, params: &Value) -> Outcome {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return Outcome::Err(rpc(
                INVALID_PARAMS,
                "`resources/read` needs a string `uri`",
                None,
            ));
        };
        match self.read(uri) {
            Ok(document) => Outcome::Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": document.mime_type(),
                    "text": document.text(),
                }],
            })),
            Err(refusal) => Outcome::Err(resource_error(&refusal)),
        }
    }

    fn read(&self, uri: &str) -> Result<Document, Refusal> {
        let Some(name) = skill_name(uri)? else {
            for provider in &self.resources {
                match provider.read(uri) {
                    Ok(document) => return Ok(document),
                    Err(refusal) if refusal.code() == Refusal::UNKNOWN => {}
                    Err(refusal) => return Err(refusal),
                }
            }
            return Err(Refusal::new(
                Refusal::UNKNOWN,
                format!("no provider serves `{uri}`"),
            ));
        };
        self.read_skill(name)
            .map(|document| Document::new(document.document().to_owned(), "text/markdown"))
    }

    fn skills_list(&self) -> Value {
        json!({
            "skills": self.skill_list().iter().map(Skill::entry).collect::<Vec<Value>>(),
        })
    }

    fn skills_get(&self, params: &Value) -> Outcome {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Outcome::Err(rpc(
                INVALID_PARAMS,
                "`skills/get` needs a string `name`",
                None,
            ));
        };
        match self.read_skill(name) {
            Ok(document) => Outcome::Ok(json!({
                "skill": {
                    "name": document.name(),
                    "description": document.description(),
                    "document": document.document(),
                },
            })),
            Err(refusal) => Outcome::Err(resource_error(&refusal)),
        }
    }

    fn read_skill(&self, name: &str) -> Result<SkillDocument, Refusal> {
        for provider in &self.skills {
            match provider.get(name) {
                Ok(document) => return Ok(document),
                Err(refusal) if refusal.code() == Refusal::UNKNOWN => {}
                Err(refusal) => return Err(refusal),
            }
        }
        Err(Refusal::new(
            Refusal::UNKNOWN,
            format!("this server has no skill `{name}`"),
        ))
    }

    fn skill_list(&self) -> Vec<Skill> {
        let mut seen = BTreeSet::new();
        let mut skills = Vec::new();
        for provider in &self.skills {
            for skill in provider.list() {
                if seen.insert(skill.name().to_owned()) {
                    skills.push(skill);
                }
            }
        }
        skills
    }
}

// ------------------------------------------------------------ streamable HTTP

/// One request the host's HTTP listener hands to [`StreamableHttp`].
///
/// Header names are lowercased at construction, so a lookup is the protocol's
/// case-insensitive one and a caller does not have to know that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    method: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpRequest {
    /// A request with a method and a body.
    #[must_use]
    pub fn new(method: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// A `POST`, the one method streamable HTTP uses for a message.
    #[must_use]
    pub fn post(body: impl Into<String>) -> Self {
        Self::new("POST", body)
    }

    /// Add one header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers
            .push((name.to_ascii_lowercase(), value.to_owned()));
        self
    }

    /// The method.
    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }

    /// One header's value, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(field, _value)| field.eq_ignore_ascii_case(name))
            .map(|(_field, value)| value.as_str())
    }
}

/// One answer [`StreamableHttp`] produces: a status, headers and a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    const fn new(status: u16, headers: Vec<(String, String)>, body: String) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// The status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// One header's value, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(field, _value)| field.eq_ignore_ascii_case(name))
            .map(|(_field, value)| value.as_str())
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// The server side of MCP's streamable HTTP transport: one POST per message.
///
/// The listener is the host's. This type turns one [`HttpRequest`] into one
/// [`HttpResponse`], which is the whole transport: it opens no socket, holds no
/// connection and knows nothing about TLS. The session id, when the host uses
/// one, is supplied at construction and echoed in every response; it is not
/// generated here, because a value minted from a clock or a random source inside
/// a handler is not replayable and the party that owns the session table is the
/// one that can name a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamableHttp {
    session: Option<String>,
}

impl StreamableHttp {
    /// A transport with no session header: every request is independent.
    #[must_use]
    pub const fn new() -> Self {
        Self { session: None }
    }

    /// A transport that names one session.
    #[must_use]
    pub fn with_session(session: impl Into<String>) -> Self {
        Self {
            session: Some(session.into()),
        }
    }

    /// The session id, when one is configured.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// Answer one HTTP request.
    ///
    /// The rules, in the order they are applied: `POST` only; a declared content
    /// type must be `application/json`; the body must parse as one JSON-RPC
    /// message; a configured session must match, except that the `initialize`
    /// request may be the first one and arrive without it; a declared
    /// `mcp-protocol-version` must be the version this server speaks. A
    /// notification is `202` with no body, as MCP says; a request is `200` with
    /// the one reply as `application/json`.
    #[must_use]
    pub fn handle(&self, server: &mut Server, request: &HttpRequest) -> HttpResponse {
        if !request.method().eq_ignore_ascii_case("POST") {
            return self.response(
                405,
                vec![("allow".to_owned(), "POST".to_owned())],
                String::new(),
            );
        }
        if let Some(content_type) = request.header("content-type") {
            let base = content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if base != "application/json" {
                return self.transport_refusal(
                    415,
                    "the streamable HTTP transport carries `application/json`",
                );
            }
        }
        let message = match Message::parse(request.body()) {
            Ok(message) => message,
            Err(error) => {
                return HttpResponse::new(
                    400,
                    json_headers(),
                    parse_error_frame(&error).to_string(),
                );
            }
        };
        if let Some(session) = &self.session {
            match request.header("mcp-session-id") {
                Some(seen) if seen != session => {
                    return self.transport_refusal(404, "the session id is not this session");
                }
                Some(_) => {}
                None => {
                    let initial = matches!(
                        &message,
                        Message::Request { method, .. } if method == "initialize"
                    );
                    if !initial {
                        return self.transport_refusal(
                            400,
                            "a request after `initialize` must carry `mcp-session-id`",
                        );
                    }
                }
            }
        }
        if let Some(version) = request.header("mcp-protocol-version")
            && version != PROTOCOL_VERSION
        {
            return self.transport_refusal(
                400,
                &format!("this server speaks `{PROTOCOL_VERSION}` and not `{version}`"),
            );
        }
        server.handle(&message).map_or_else(
            || self.response(202, Vec::new(), String::new()),
            |reply| self.response(200, json_headers(), reply.to_value().to_string()),
        )
    }

    fn response(
        &self,
        status: u16,
        mut headers: Vec<(String, String)>,
        body: String,
    ) -> HttpResponse {
        if let Some(session) = &self.session {
            headers.push(("mcp-session-id".to_owned(), session.clone()));
        }
        HttpResponse::new(status, headers, body)
    }

    fn transport_refusal(&self, status: u16, reason: &str) -> HttpResponse {
        let body = json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": INVALID_REQUEST,
                "message": reason,
                "data": {"code": "mcp.transport"},
            },
        })
        .to_string();
        self.response(status, json_headers(), body)
    }
}

impl Default for StreamableHttp {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------------ plumbing

/// Why serving a stream ended.
#[derive(Debug)]
pub enum ServerError {
    /// A frame could not be read or written.
    Line(LineError),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Line(error) => write!(f, "the server transport failed: {error}"),
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Line(error) => Some(error),
        }
    }
}

impl From<LineError> for ServerError {
    fn from(error: LineError) -> Self {
        Self::Line(error)
    }
}

/// The `skill://<name>/SKILL.md` URI for one skill.
fn skill_uri(name: &str) -> String {
    format!("{SKILL_URI}{name}/{SKILL_FILE}")
}

/// The skill a `skill://` URI names, or `None` when it is not one.
///
/// # Errors
///
/// Returns [`Refusal::MALFORMED_URI`] for a URI under the skill scheme that is
/// not `<name>/SKILL.md`. It is a refusal rather than an unknown resource because
/// a client that spelled a skill URI is addressing this surface and should be
/// told what it got wrong; a URI under another scheme is the providers'.
fn skill_name(uri: &str) -> Result<Option<&str>, Refusal> {
    let Some(rest) = uri.strip_prefix(SKILL_URI) else {
        return Ok(None);
    };
    let Some((name, file)) = rest.rsplit_once('/') else {
        return Err(Refusal::new(
            Refusal::MALFORMED_URI,
            format!("`{uri}` is not `{SKILL_URI}<name>/{SKILL_FILE}`"),
        ));
    };
    if file != SKILL_FILE || name.is_empty() || name.contains('/') {
        return Err(Refusal::new(
            Refusal::MALFORMED_URI,
            format!("`{uri}` is not `{SKILL_URI}<name>/{SKILL_FILE}`"),
        ));
    }
    Ok(Some(name))
}

fn rpc(code: i64, message: &str, data: Option<Value>) -> RpcError {
    RpcError {
        code,
        message: message.to_owned(),
        data,
    }
}

/// The JSON-RPC error a resource refusal becomes.
fn resource_error(refusal: &Refusal) -> RpcError {
    let code = match refusal.code() {
        Refusal::UNKNOWN => RESOURCE_NOT_FOUND,
        Refusal::MALFORMED_URI | Refusal::ESCAPE | Refusal::TOO_LARGE => INVALID_PARAMS,
        _ => INTERNAL_ERROR,
    };
    rpc(
        code,
        refusal.reason(),
        Some(json!({"code": refusal.code()})),
    )
}

fn parse_error_frame(error: &ParseError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": Value::Null,
        "error": {"code": PARSE_ERROR, "message": error.to_string()},
    })
}

fn json_headers() -> Vec<(String, String)> {
    vec![("content-type".to_owned(), "application/json".to_owned())]
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::{
        Audit, Audited, Document, Generated, HttpRequest, MAX_RESOURCE_BYTES, MAX_RESOURCES,
        Message, Notes, Outcome, PROTOCOL_VERSION, Reach, Refusal, Resource, Resources, Served,
        Server, Skill, SkillDocument, Skills, StreamableHttp, Tool, Tools, WriteAccess,
    };
    use crate::replen_mcp::gate::{Basis, Call, Decision, Gate, Verdict};
    use crate::replen_mcp::message::Id;

    const READ_TOOLS: [&str; 5] = [
        "knowledge.context_for_task",
        "vault.read",
        "graph.query",
        "plan.read",
        "skills.list",
    ];

    const WRITE_TOOLS: [&str; 2] = ["vault.write", "plan.edit"];

    /// A tool provider with the five read tools the item names and two write
    /// tools, recording every invocation.
    #[derive(Default)]
    struct Surface {
        invoked: Mutex<Vec<(String, serde_json::Value)>>,
    }

    impl Surface {
        fn invocations(&self) -> Vec<(String, serde_json::Value)> {
            self.invoked
                .lock()
                .map_or_else(|_poison| Vec::new(), |seen| seen.clone())
        }

        fn count(&self) -> usize {
            self.invoked.lock().map_or(0, |seen| seen.len())
        }
    }

    impl Tools for Surface {
        fn catalog(&self) -> Vec<Tool> {
            let mut tools: Vec<Tool> = READ_TOOLS
                .iter()
                .map(|name| {
                    Tool::new(
                        *name,
                        "a read tool",
                        serde_json::json!({"type": "object"}),
                        Reach::Read,
                    )
                })
                .collect();
            tools.extend(WRITE_TOOLS.iter().map(|name| {
                Tool::new(
                    *name,
                    "a write tool",
                    serde_json::json!({"type": "object"}),
                    Reach::Write,
                )
            }));
            tools
        }

        fn invoke(
            &self,
            tool: &str,
            arguments: &serde_json::Value,
        ) -> Result<serde_json::Value, Refusal> {
            if let Ok(mut seen) = self.invoked.lock() {
                seen.push((tool.to_owned(), arguments.clone()));
            }
            Ok(serde_json::json!({"tool": tool, "arguments": arguments}))
        }
    }

    /// A tool provider holding exactly one declared tool, for the name-ownership
    /// tests.
    struct OneTool(Tool);

    impl Tools for OneTool {
        fn catalog(&self) -> Vec<Tool> {
            vec![self.0.clone()]
        }

        fn invoke(
            &self,
            tool: &str,
            _arguments: &serde_json::Value,
        ) -> Result<serde_json::Value, Refusal> {
            Ok(serde_json::json!({"tool": tool}))
        }
    }

    /// A skills provider: two skills, each rendered the way S5.11 will render a
    /// `SKILL.toml`, with generated frontmatter.
    struct Catalog;

    impl Skills for Catalog {
        fn list(&self) -> Vec<Skill> {
            vec![
                Skill::new("alpha", "The first skill."),
                Skill::new("beta", "The second skill."),
            ]
        }

        fn get(&self, name: &str) -> Result<SkillDocument, Refusal> {
            let description = match name {
                "alpha" => "The first skill.",
                "beta" => "The second skill.",
                _ => {
                    return Err(Refusal::new(Refusal::UNKNOWN, format!("no skill `{name}`")));
                }
            };
            Ok(SkillDocument::new(
                name,
                description,
                format!(
                    "---\nname: {name}\ndescription: {description}\ngenerated: true\n---\n\n# {name}\n"
                ),
            ))
        }
    }

    /// A gate with one answer, counting its questions.
    struct FixedGate {
        verdict: Verdict,
        asked: Arc<AtomicUsize>,
    }

    impl Gate for FixedGate {
        fn decide(&self, _call: &Call) -> Verdict {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.verdict
        }
    }

    /// A sink that keeps every line.
    #[derive(Default)]
    struct Records {
        seen: Mutex<Vec<Audited>>,
    }

    impl Records {
        fn lines(&self) -> Vec<Audited> {
            self.seen
                .lock()
                .map_or_else(|_poison| Vec::new(), |seen| seen.clone())
        }
    }

    impl Audit for Records {
        fn record(&self, record: &Audited) {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(record.clone());
            }
        }
    }

    /// One server, its fixtures, and the counters a test reads afterwards.
    struct Harness {
        server: Server,
        surface: Arc<Surface>,
        asked: Arc<AtomicUsize>,
        records: Arc<Records>,
        fixture: crate::replen_testkit::TempDir,
    }

    #[derive(Clone, Copy)]
    enum Writes {
        Enabled,
        Disabled,
    }

    /// A vault with one note, and a generated coverage card and plan snapshot.
    fn start(verdict: Verdict, writes: Writes) -> Result<Harness, Box<dyn std::error::Error>> {
        let fixture = crate::replen_testkit::TempDir::new("mcp-server")?;
        let root = fixture.join("vault");
        std::fs::create_dir_all(root.join("public"))?;
        std::fs::write(
            root.join("public/a.md"),
            "# A note\n\nHello from the vault.\n",
        )?;

        let surface = Arc::new(Surface::default());
        let asked = Arc::new(AtomicUsize::new(0));
        let records = Arc::new(Records::default());
        let gate = Arc::new(FixedGate {
            verdict,
            asked: Arc::clone(&asked),
        });
        let mut server = Server::new(gate)
            .with_tools(Arc::clone(&surface) as Arc<dyn Tools>)
            .with_resources(Arc::new(Notes::new(&root)?))
            .with_resources(Arc::new(
                Generated::new()
                    .with(
                        Resource::new(
                            "coverage://cards/replen-mcp.md",
                            "replen-mcp coverage card",
                            "text/markdown",
                        ),
                        Document::new("# coverage\n\nmcp server\n", "text/markdown"),
                    )
                    .with(
                        Resource::new("plan://snapshot/1", "plan snapshot", "application/json"),
                        Document::new("{\"items\":[]}", "application/json"),
                    ),
            ))
            .with_skills(Arc::new(Catalog))
            .with_audit(Arc::clone(&records) as Arc<dyn Audit>)
            .with_writes(if matches!(writes, Writes::Enabled) {
                WriteAccess::Enabled
            } else {
                WriteAccess::Disabled
            });
        // A connected client has completed the handshake before it calls
        // anything; the harness stands for one, so the guard does not turn every
        // test below into a test of the guard.
        let _ = server.handle(&Message::request(
            Id::Number(0),
            "initialize",
            serde_json::json!({"protocolVersion": PROTOCOL_VERSION}),
        ));
        Ok(Harness {
            server,
            surface,
            asked,
            records,
            fixture,
        })
    }

    fn call(
        server: &mut Server,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Result<Message, Box<dyn std::error::Error>> {
        server
            .handle(&Message::request(
                Id::Number(1),
                "tools/call",
                serde_json::json!({"name": tool, "arguments": arguments}),
            ))
            .ok_or_else(|| "`tools/call` produced no reply".into())
    }

    fn result(reply: &Message) -> Result<&serde_json::Value, Box<dyn std::error::Error>> {
        match reply {
            Message::Response {
                outcome: Outcome::Ok(result),
                ..
            } => Ok(result),
            other => Err(format!("expected a result, got {other:?}").into()),
        }
    }

    fn refusal(reply: &Message) -> Result<&serde_json::Value, Box<dyn std::error::Error>> {
        match reply {
            Message::Response {
                outcome: Outcome::Err(error),
                ..
            } => error
                .data
                .as_ref()
                .ok_or_else(|| format!("the refusal carried no data: {error:?}").into()),
            other => Err(format!("expected a refusal, got {other:?}").into()),
        }
    }

    fn code(reply: &Message) -> Result<String, Box<dyn std::error::Error>> {
        let data = refusal(reply)?;
        data.get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("the refusal carried no code: {data}").into())
    }

    fn rpc_code(reply: &Message) -> Result<i64, Box<dyn std::error::Error>> {
        match reply {
            Message::Response {
                outcome: Outcome::Err(error),
                ..
            } => Ok(error.code),
            other => Err(format!("expected a refusal, got {other:?}").into()),
        }
    }

    fn replies(output: &[u8]) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
        let text = String::from_utf8(output.to_vec())?;
        text.lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .map_err(|error| format!("`{line}` is not JSON: {error}").into())
            })
            .collect()
    }

    #[test]
    fn server_lists_tools_reads_a_note_and_lists_skills() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let frames = [
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": PROTOCOL_VERSION}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read",
                "params": {"uri": "vault://public/a.md"}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "skills/list"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 6, "method": "resources/read",
                "params": {"uri": "skill://alpha/SKILL.md"}}),
        ];
        let input = frames
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<String>>()
            .join("\n")
            + "\n";
        let mut output = Vec::new();
        harness
            .server
            .serve(std::io::Cursor::new(input.into_bytes()), &mut output)?;

        let replies = replies(&output)?;
        assert_eq!(replies.len(), 6, "one reply per request");

        assert_eq!(replies[0]["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "replen");
        assert!(replies[0]["result"]["capabilities"]["tools"].is_object());

        let tools = replies[1]["result"]["tools"]
            .as_array()
            .ok_or("`tools/list` carried no tools")?;
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for name in READ_TOOLS {
            assert!(names.contains(&name), "`{name}` is missing: {names:?}");
        }
        for name in WRITE_TOOLS {
            assert!(
                !names.contains(&name),
                "write tool `{name}` was listed while writes are off"
            );
        }

        assert_eq!(
            replies[2]["result"]["contents"][0]["text"],
            "# A note\n\nHello from the vault.\n"
        );
        assert_eq!(
            replies[2]["result"]["contents"][0]["mimeType"],
            "text/markdown"
        );

        let skills: Vec<&str> = replies[3]["result"]["skills"]
            .as_array()
            .ok_or("`skills/list` carried no skills")?
            .iter()
            .filter_map(|skill| skill["name"].as_str())
            .collect();
        assert_eq!(skills, ["alpha", "beta"]);

        let uris: Vec<&str> = replies[4]["result"]["resources"]
            .as_array()
            .ok_or("`resources/list` carried no resources")?
            .iter()
            .filter_map(|resource| resource["uri"].as_str())
            .collect();
        for uri in [
            "vault://public/a.md",
            "skill://alpha/SKILL.md",
            "coverage://cards/replen-mcp.md",
            "plan://snapshot/1",
        ] {
            assert!(uris.contains(&uri), "`{uri}` is missing from {uris:?}");
        }
        assert!(
            !uris.contains(&"footer://never"),
            "a URI nothing serves was listed: {uris:?}"
        );
        assert_eq!(
            harness.surface.count(),
            0,
            "a read request must not invoke a tool"
        );
        assert_eq!(harness.asked.load(Ordering::SeqCst), 0);

        let document = replies[5]["result"]["contents"][0]["text"]
            .as_str()
            .ok_or("the skill resource carried no text")?;
        assert!(document.contains("name: alpha"), "{document}");
        assert!(document.contains("generated: true"), "{document}");
        Ok(())
    }

    #[test]
    fn server_a_resource_cannot_escape_the_vault_root() -> Result<(), Box<dyn std::error::Error>> {
        let mut harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let outside = harness.fixture.join("outside.md");
        std::fs::write(&outside, "a secret outside the vault\n")?;
        let root = harness.fixture.join("vault");
        std::os::unix::fs::symlink(&outside, root.join("public/link.md"))?;

        for uri in [
            "vault://../outside.md",
            "vault:///etc/passwd",
            "vault://public/../../outside.md",
            "vault://public/link.md",
        ] {
            let reply = harness
                .server
                .handle(&Message::request(
                    Id::Number(1),
                    "resources/read",
                    serde_json::json!({"uri": uri}),
                ))
                .ok_or("`resources/read` produced no reply")?;
            assert_eq!(
                code(&reply)?,
                "resource.escape",
                "`{uri}` was not refused as an escape: {reply:?}"
            );
            let data = refusal(&reply)?;
            let message = data
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            assert_eq!(message, "resource.escape");
            if let Message::Response {
                outcome: Outcome::Err(error),
                ..
            } = &reply
            {
                assert!(
                    !error.message.contains("a secret"),
                    "the refusal quoted the file it refused: {error:?}"
                );
            }
        }

        // The same server still reads the note it is rooted at.
        let reply = harness
            .server
            .handle(&Message::request(
                Id::Number(2),
                "resources/read",
                serde_json::json!({"uri": "vault://public/a.md"}),
            ))
            .ok_or("`resources/read` produced no reply")?;
        let answered = result(&reply)?;
        assert_eq!(
            answered["contents"][0]["text"],
            "# A note\n\nHello from the vault.\n"
        );
        Ok(())
    }

    #[test]
    fn server_a_resource_read_refuses_a_hardlink() -> Result<(), Box<dyn std::error::Error>> {
        let mut harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let root = harness.fixture.join("vault");
        std::fs::create_dir_all(root.join("internal"))?;
        std::fs::write(root.join("internal/b.md"), "SECRET\n")?;
        // A second directory entry for the same inode: the resolved path of
        // `public/hard.md` is inside the root, so containment alone allows it,
        // and only the link count says the bytes belong to `internal/b.md`.
        std::fs::hard_link(root.join("internal/b.md"), root.join("public/hard.md"))?;

        let reply = harness
            .server
            .handle(&Message::request(
                Id::Number(1),
                "resources/read",
                serde_json::json!({"uri": "vault://public/hard.md"}),
            ))
            .ok_or("`resources/read` produced no reply")?;
        assert_eq!(
            code(&reply)?,
            "resource.escape",
            "a hardlinked note was served: {reply:?}"
        );
        if let Message::Response {
            outcome: Outcome::Err(error),
            ..
        } = &reply
        {
            assert!(
                !error.message.contains("SECRET"),
                "the refusal quoted the file it refused: {error:?}"
            );
        }
        assert_eq!(
            harness.records.lines().len(),
            0,
            "a resource read is not a tool call and writes no audit line"
        );
        Ok(())
    }

    #[test]
    fn server_a_resource_read_refuses_a_note_over_the_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let root = harness.fixture.join("vault");
        std::fs::write(
            root.join("public/big.md"),
            vec![b'x'; MAX_RESOURCE_BYTES + 1],
        )?;

        let reply = harness
            .server
            .handle(&Message::request(
                Id::Number(1),
                "resources/read",
                serde_json::json!({"uri": "vault://public/big.md"}),
            ))
            .ok_or("`resources/read` produced no reply")?;
        assert_eq!(
            code(&reply)?,
            "resource.too_large",
            "an oversized note was served: {reply:?}"
        );
        assert_eq!(
            rpc_code(&reply)?,
            -32602,
            "a too-large read is a client-side size question, not a server fault"
        );
        Ok(())
    }

    #[test]
    fn server_a_resource_list_is_capped() -> Result<(), Box<dyn std::error::Error>> {
        // One provider's own walk is bounded, so a vault with one note over the
        // cap lists exactly the cap.
        let harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let root = harness.fixture.join("vault");
        std::fs::create_dir_all(root.join("bulk"))?;
        for index in 0..=MAX_RESOURCES {
            std::fs::write(root.join(format!("bulk/n{index:05}.md")), "# note\n")?;
        }
        assert_eq!(
            Notes::new(&root)?.list().len(),
            MAX_RESOURCES,
            "`Notes` did not truncate its own walk"
        );
        let mut server = harness.server;
        let listed = server
            .handle(&Message::request(
                Id::Number(1),
                "resources/list",
                serde_json::Value::Null,
            ))
            .ok_or("`resources/list` produced no reply")?;
        let resources = result(&listed)?["resources"]
            .as_array()
            .ok_or("`resources/list` carried no resources")?;
        assert_eq!(
            resources.len(),
            MAX_RESOURCES,
            "one `resources/list` answer outgrew the cap"
        );

        // The cap belongs to the answer, not to one provider: two generated
        // documents of the cap each must still list exactly the cap.
        let batch = |prefix: &str| {
            (0..MAX_RESOURCES).fold(Generated::new(), |set, index| {
                set.with(
                    Resource::new(
                        format!("{prefix}://{index:05}.md"),
                        "generated",
                        "text/markdown",
                    ),
                    Document::new("x", "text/markdown"),
                )
            })
        };
        let gate = Arc::new(FixedGate {
            verdict: Verdict::allow(Basis::Rule),
            asked: Arc::new(AtomicUsize::new(0)),
        });
        let mut server = Server::new(gate)
            .with_resources(Arc::new(batch("alpha")))
            .with_resources(Arc::new(batch("beta")));
        let _ = server.handle(&Message::request(
            Id::Number(0),
            "initialize",
            serde_json::json!({"protocolVersion": PROTOCOL_VERSION}),
        ));
        let listed = server
            .handle(&Message::request(
                Id::Number(2),
                "resources/list",
                serde_json::Value::Null,
            ))
            .ok_or("`resources/list` produced no reply")?;
        let resources = result(&listed)?["resources"]
            .as_array()
            .ok_or("`resources/list` carried no resources")?;
        assert_eq!(
            resources.len(),
            MAX_RESOURCES,
            "two providers pushed one answer past the cap"
        );
        Ok(())
    }

    #[test]
    fn server_a_malformed_skill_uri_is_invalid_params() -> Result<(), Box<dyn std::error::Error>> {
        let mut harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        for uri in [
            "skill://alpha",
            "skill://alpha/README.md",
            "skill://alpha/beta/SKILL.md",
            "skill:///SKILL.md",
        ] {
            let reply = harness
                .server
                .handle(&Message::request(
                    Id::Number(1),
                    "resources/read",
                    serde_json::json!({"uri": uri}),
                ))
                .ok_or("`resources/read` produced no reply")?;
            assert_eq!(
                rpc_code(&reply)?,
                -32602,
                "`{uri}` was not an invalid-params refusal: {reply:?}"
            );
            assert_eq!(
                code(&reply)?,
                "resource.malformed",
                "`{uri}` was not refused as malformed: {reply:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn server_every_exposed_tool_is_permission_checked() -> Result<(), Box<dyn std::error::Error>> {
        let harness = start(Verdict::deny(Basis::Rule), Writes::Disabled)?;
        let mut server = harness.server;
        let reply = call(
            &mut server,
            "knowledge.context_for_task",
            &serde_json::json!({"query": "mcp"}),
        )?;
        assert_eq!(code(&reply)?, "mcp.denied", "{reply:?}");
        assert_eq!(
            harness.asked.load(Ordering::SeqCst),
            1,
            "the gate was not asked exactly once"
        );
        assert_eq!(harness.surface.count(), 0, "a denied tool ran");

        let lines = harness.records.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].tool(), "knowledge.context_for_task");
        assert_eq!(lines[0].served(), Served::Denied);
        assert_eq!(lines[0].reach(), Reach::Read);
        assert_eq!(
            lines[0].verdict().map(Verdict::decision),
            Some(Decision::Deny)
        );
        assert_eq!(lines[0].code(), Some("mcp.denied"));
        Ok(())
    }

    #[test]
    fn server_a_write_tool_is_off_until_enabled_and_then_checked()
    -> Result<(), Box<dyn std::error::Error>> {
        let harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let mut server = harness.server;
        let reply = call(
            &mut server,
            "vault.write",
            &serde_json::json!({"path": "public/b.md"}),
        )?;
        assert_eq!(code(&reply)?, "mcp.writes_disabled", "{reply:?}");
        assert_eq!(
            harness.asked.load(Ordering::SeqCst),
            0,
            "a disabled tool asked the gate"
        );
        assert_eq!(harness.surface.count(), 0, "a disabled tool ran");
        let lines = harness.records.lines();
        assert_eq!(lines[0].served(), Served::Disabled);
        assert_eq!(lines[0].reach(), Reach::Write);

        let harness = start(Verdict::allow(Basis::Rule), Writes::Enabled)?;
        let mut server = harness.server;
        let listed = server
            .handle(&Message::request(
                Id::Number(2),
                "tools/list",
                serde_json::Value::Null,
            ))
            .ok_or("`tools/list` produced no reply")?;
        let listed_result = result(&listed)?;
        let names: Vec<&str> = listed_result["tools"]
            .as_array()
            .ok_or("no tools")?
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"vault.write"), "{names:?}");

        let reply = call(
            &mut server,
            "vault.write",
            &serde_json::json!({"path": "public/b.md"}),
        )?;
        let answered = result(&reply)?;
        assert_eq!(answered["isError"], false, "{reply:?}");
        assert_eq!(harness.asked.load(Ordering::SeqCst), 1);
        assert_eq!(harness.surface.invocations()[0].0, "vault.write");

        // An allowed call writes its own line, with the answer the gate gave:
        // deleting the `Served::Allowed` record would leave the call answered
        // and this assertion is what notices.
        let lines = harness.records.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].tool(), "vault.write");
        assert_eq!(lines[0].reach(), Reach::Write);
        assert_eq!(lines[0].served(), Served::Allowed);
        assert_eq!(
            lines[0].verdict().map(Verdict::decision),
            Some(Decision::Allow)
        );
        assert_eq!(lines[0].verdict().map(Verdict::basis), Some(Basis::Rule));
        assert_eq!(lines[0].code(), None);
        Ok(())
    }

    #[test]
    fn server_a_hidden_write_tool_keeps_its_name() -> Result<(), Box<dyn std::error::Error>> {
        let gate = Arc::new(FixedGate {
            verdict: Verdict::allow(Basis::Rule),
            asked: Arc::new(AtomicUsize::new(0)),
        });
        let hidden = OneTool(Tool::new(
            "shared",
            "a write tool",
            serde_json::json!({"type": "object"}),
            Reach::Write,
        ));
        let read = OneTool(Tool::new(
            "shared",
            "a read tool",
            serde_json::json!({"type": "object"}),
            Reach::Read,
        ));
        let mut server = Server::new(gate)
            .with_tools(Arc::new(hidden) as Arc<dyn Tools>)
            .with_tools(Arc::new(read) as Arc<dyn Tools>);
        let _ = server.handle(&Message::request(
            Id::Number(0),
            "initialize",
            serde_json::json!({"protocolVersion": PROTOCOL_VERSION}),
        ));

        let listed = server
            .handle(&Message::request(
                Id::Number(1),
                "tools/list",
                serde_json::Value::Null,
            ))
            .ok_or("`tools/list` produced no reply")?;
        let names: Vec<&str> = result(&listed)?["tools"]
            .as_array()
            .ok_or("`tools/list` carried no tools")?
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(
            !names.contains(&"shared"),
            "a read provider resurfaced a name a hidden write tool owns: {names:?}"
        );

        // `find_tool` resolves the name to the first declaration, which is the
        // hidden write tool; the call is refused and audited rather than
        // reaching the read provider's implementation.
        let reply = call(&mut server, "shared", &serde_json::json!({}))?;
        assert_eq!(code(&reply)?, "mcp.writes_disabled", "{reply:?}");
        Ok(())
    }

    #[test]
    fn server_a_destructive_tool_is_never_allowed_by_silence()
    -> Result<(), Box<dyn std::error::Error>> {
        let harness = start(Verdict::allow(Basis::Default), Writes::Enabled)?;
        let mut server = harness.server;
        let reply = call(&mut server, "plan.edit", &serde_json::json!({}))?;
        assert_eq!(code(&reply)?, "mcp.denied", "{reply:?}");
        assert_eq!(harness.surface.count(), 0, "a tool awaiting a human ran");
        let lines = harness.records.lines();
        assert_eq!(lines[0].served(), Served::Denied);
        assert_eq!(
            lines[0].verdict().map(Verdict::decision),
            Some(Decision::Deny)
        );

        // The same silence allows a read tool: `for_call` raises only a
        // destructive tool's allow-from-default.
        let reply = call(&mut server, "plan.read", &serde_json::json!({}))?;
        let answered = result(&reply)?;
        assert_eq!(answered["isError"], false, "{reply:?}");
        Ok(())
    }

    #[test]
    fn server_streamable_http_carries_one_message_per_post()
    -> Result<(), Box<dyn std::error::Error>> {
        let harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let mut server = harness.server;
        let http = StreamableHttp::with_session("session-7");

        let initialize = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": PROTOCOL_VERSION}})
        .to_string();
        let first = http.handle(
            &mut server,
            &HttpRequest::post(&initialize).with_header("content-type", "application/json"),
        );
        assert_eq!(first.status(), 200);
        assert_eq!(first.header("content-type"), Some("application/json"));
        assert_eq!(first.header("mcp-session-id"), Some("session-7"));
        let body: serde_json::Value = serde_json::from_str(first.body())?;
        assert_eq!(body["result"]["protocolVersion"], PROTOCOL_VERSION);

        let list =
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string();
        let absent = http.handle(&mut server, &HttpRequest::post(&list));
        assert_eq!(
            absent.status(),
            400,
            "a request without its session was served"
        );
        let present = http.handle(
            &mut server,
            &HttpRequest::post(&list).with_header("mcp-session-id", "session-7"),
        );
        assert_eq!(present.status(), 200);
        let body: serde_json::Value = serde_json::from_str(present.body())?;
        assert!(body["result"]["tools"].is_array());

        let get = http.handle(&mut server, &HttpRequest::new("GET", ""));
        assert_eq!(get.status(), 405);
        assert_eq!(get.header("allow"), Some("POST"));

        let wrong_type = http.handle(
            &mut server,
            &HttpRequest::post(&list)
                .with_header("mcp-session-id", "session-7")
                .with_header("content-type", "text/plain"),
        );
        assert_eq!(wrong_type.status(), 415);

        let wrong_version = http.handle(
            &mut server,
            &HttpRequest::post(&list)
                .with_header("mcp-session-id", "session-7")
                .with_header("mcp-protocol-version", "1999-01-01"),
        );
        assert_eq!(wrong_version.status(), 400);

        let notification =
            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
                .to_string();
        let accepted = http.handle(
            &mut server,
            &HttpRequest::post(&notification).with_header("mcp-session-id", "session-7"),
        );
        assert_eq!(accepted.status(), 202);
        assert_eq!(accepted.body(), "");
        Ok(())
    }

    #[test]
    fn server_answers_a_broken_frame_and_keeps_serving() -> Result<(), Box<dyn std::error::Error>> {
        let harness = start(Verdict::allow(Basis::Rule), Writes::Disabled)?;
        let mut server = harness.server;
        let input = "this is not json\n{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n";
        let mut output = Vec::new();
        server.serve(std::io::Cursor::new(input.as_bytes().to_vec()), &mut output)?;
        let replies = replies(&output)?;
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[0]["id"], serde_json::Value::Null);
        assert!(replies[1]["result"].is_object(), "{:?}", replies[1]);
        Ok(())
    }
}
