//! The tool index: name, description and server, and the schema only on demand.
//!
//! `SPEC.md` 6, mechanism 3, is the reason this module exists: "MCP tools behind
//! a search index, not eager schemas", 85-96% fewer schema tokens. A server with
//! forty tools whose schemas are injected costs forty schemas in every request
//! forever. A server with forty tools whose *names and descriptions* are indexed
//! costs forty lines, and the one schema that is loaded is the one that was
//! chosen.
//!
//! # What the catalog renders
//!
//! [`ToolIndex::catalog`] renders `server`, `name`, `description` and
//! `destructive`, and nothing else. It is the whole of what a model sees until it
//! chooses a tool, and [`ToolIndex::schema`] is the only other exit. That split
//! is a property of the type: [`ToolEntry`]'s schema field has no accessor that
//! the catalog uses, and `tests/discovery.rs` measures the rendered bytes of a
//! forty-tool server against the bytes of one schema to prove no schema reached
//! the catalog.
//!
//! # `destructive`, and why silence is destructive
//!
//! MCP's `ToolAnnotations.destructiveHint` says: *if omitted, the default value
//! is true*, and `readOnlyHint` defaults to false. So a tool that declares
//! nothing is destructive, and a tool that declares `readOnlyHint: true` is not.
//! Reading it the other way - "no annotation means safe" - would release every
//! unannotated tool through a gate that has no opinion, which is the one thing
//! `docs/permissions.md` says a default may never do. [`ToolEntry::destructive`]
//! implements the specification's default, and
//! [`crate::replen_mcp::Verdict::for_call`] is where it raises an allow-from-silence to
//! `ask`.
//!
//! # Search, and why it is not a ranking
//!
//! [`ToolIndex::search`] is a case-insensitive substring match over the name and
//! the description, in index order. It is deterministic and it is not a model: a
//! server's tool list is small, the query is a word, and a score nobody can
//! explain is a second thing to debug when the wrong tool is chosen. The order is
//! the server's, which is stable across two `tools/list` calls to the same
//! server.

use serde_json::{Value, json};

use crate::replen_mcp::error::McpError;

/// One tool, as the index holds it.
#[derive(Debug, Clone)]
pub struct ToolEntry {
    server: String,
    name: String,
    description: String,
    destructive: bool,
    schema: Value,
}

impl ToolEntry {
    /// One `tools/list` entry.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the entry has no `name`, or a
    /// description that is not a string.
    pub fn parse(server: &str, tool: &Value) -> Result<Self, McpError> {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| McpError::Protocol {
                server: server.to_owned(),
                reason: "a `tools/list` entry has no `name`".to_owned(),
            })?;
        let description = match tool.get("description") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(_other) => {
                return Err(McpError::Protocol {
                    server: server.to_owned(),
                    reason: format!("tool `{name}` has a description that is not a string"),
                });
            }
        };
        let schema = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        Ok(Self {
            server: server.to_owned(),
            name: name.to_owned(),
            description,
            destructive: destructive(tool.get("annotations")),
            schema,
        })
    }

    /// The server.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The tool's name, as the server spelled it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The one-line description, or the empty string.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether the tool may change something.
    #[must_use]
    pub const fn destructive(&self) -> bool {
        self.destructive
    }

    /// The full input schema. The only way to reach it, and the catalog never
    /// calls it.
    #[must_use]
    pub const fn schema(&self) -> &Value {
        &self.schema
    }

    /// The entry as the catalog renders it: four fields, no schema.
    #[must_use]
    pub fn summary(&self) -> Value {
        json!({
            "server": self.server,
            "name": self.name,
            "description": self.description,
            "destructive": self.destructive,
        })
    }
}

/// Whether a tool is destructive, per MCP's annotation defaults.
fn destructive(annotations: Option<&Value>) -> bool {
    let annotations = annotations.unwrap_or(&Value::Null);
    let read_only = annotations
        .get("readOnlyHint")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if read_only {
        return false;
    }
    annotations
        .get("destructiveHint")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// Every tool this client has discovered, across every server it holds.
#[derive(Debug, Clone, Default)]
pub struct ToolIndex {
    entries: Vec<ToolEntry>,
}

impl ToolIndex {
    /// An empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one page of `tools/list`.
    ///
    /// A tool the index already holds for the same server is replaced: the
    /// server's later answer wins, which is what `notifications/tools/list_changed`
    /// followed by a fresh `tools/list` means.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] from [`ToolEntry::parse`].
    pub fn extend(&mut self, server: &str, tools: &[Value]) -> Result<(), McpError> {
        for tool in tools {
            let entry = ToolEntry::parse(server, tool)?;
            match self
                .entries
                .iter_mut()
                .find(|held| held.server == entry.server && held.name == entry.name)
            {
                Some(held) => *held = entry,
                None => self.entries.push(entry),
            }
        }
        Ok(())
    }

    /// Forget one server's tools, for a server that was removed.
    pub fn forget(&mut self, server: &str) {
        self.entries.retain(|entry| entry.server != server);
    }

    /// How many tools the index holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every entry, in discovery order.
    #[must_use]
    pub fn entries(&self) -> &[ToolEntry] {
        &self.entries
    }

    /// One tool, by server and name.
    #[must_use]
    pub fn get(&self, server: &str, tool: &str) -> Option<&ToolEntry> {
        self.entries
            .iter()
            .find(|entry| entry.server == server && entry.name == tool)
    }

    /// One tool's schema, which is the only way to reach it.
    #[must_use]
    pub fn schema(&self, server: &str, tool: &str) -> Option<&Value> {
        self.get(server, tool).map(ToolEntry::schema)
    }

    /// The catalog a model reads: name, description, server, destructive.
    #[must_use]
    pub fn catalog(&self) -> Value {
        json!({"tools": self.summaries()})
    }

    /// The catalog's entries as a JSON array.
    #[must_use]
    pub fn summaries(&self) -> Value {
        Value::Array(self.entries.iter().map(ToolEntry::summary).collect())
    }

    /// The entries whose name or description contains `query`, in index order.
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&ToolEntry> {
        let needle = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                needle.is_empty()
                    || entry.name.to_lowercase().contains(&needle)
                    || entry.description.to_lowercase().contains(&needle)
            })
            .collect()
    }
}
