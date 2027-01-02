// SPDX-License-Identifier: MIT OR Apache-2.0
//! Local incremental session search index with filters, snippets and provenance.
//!
//! The index is a pure, serializable map of documents keyed by workspace,
//! session, sequence and kind. It never searches across workspaces unless the
//! caller explicitly filters for that workspace; archived, deleted and redacted
//! sessions are excluded by default. Secret-shaped tokens are redacted at
//! upsert time so raw credentials never enter the index.

use std::collections::BTreeMap;
use std::fmt;

use crate::replen_events::{Event, Payload};
use crate::replen_store::Store;
use serde::{Deserialize, Serialize};

/// Search index schema identifier.
pub const SEARCH_INDEX_SCHEMA: &str = "replen.session-search.v1";

/// Search index serialization or validation failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchError {
    /// Schema identifier mismatch or invalid field.
    Schema(String),
    /// JSON parse/serialize failure.
    Json(String),
    /// Session store read failure during backfill.
    Store(String),
}

impl fmt::Display for SearchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schema(detail) => write!(formatter, "search index schema error: {detail}"),
            Self::Json(detail) => write!(formatter, "search index JSON error: {detail}"),
            Self::Store(detail) => write!(formatter, "session store error: {detail}"),
        }
    }
}

impl std::error::Error for SearchError {}

/// One indexed session document (prompt, tool call, failure or memory note).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchDocument {
    /// Workspace/project scope; queries are restricted to this value.
    pub workspace: String,
    /// Session identifier.
    pub session_id: String,
    /// Event sequence inside the session.
    pub seq: u64,
    /// Timestamp in milliseconds since the Unix epoch, or zero when unknown.
    #[serde(default)]
    pub timestamp_ms: u64,
    /// Document kind, e.g. `prompt`, `tool_call`, `failure` or `memory`.
    pub kind: String,
    /// Indexed text (already secret-redacted).
    pub text: String,
    /// Optional tool name for `tool_call` documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Optional session/document status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Session is archived and excluded unless explicitly requested.
    #[serde(default)]
    pub archived: bool,
    /// Session is deleted and excluded unless explicitly requested.
    #[serde(default)]
    pub deleted: bool,
    /// Text was redacted and excluded unless explicitly requested.
    #[serde(default)]
    pub redacted: bool,
}

impl SearchDocument {
    /// Stable source link for a hit.
    #[must_use]
    pub fn source_link(&self) -> String {
        format!(
            "session://{}/{}/{}#{}",
            self.workspace, self.session_id, self.kind, self.seq
        )
    }
}

/// Search filter including required workspace scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFilter {
    /// Required workspace/project scope.
    pub workspace: String,
    /// Optional exact session id filter.
    pub session_id: Option<String>,
    /// Inclusive minimum timestamp in milliseconds.
    pub date_from_ms: Option<u64>,
    /// Inclusive maximum timestamp in milliseconds.
    pub date_to_ms: Option<u64>,
    /// Optional exact tool name filter.
    pub tool: Option<String>,
    /// Optional exact status filter.
    pub status: Option<String>,
    /// Include archived sessions.
    pub include_archived: bool,
    /// Include deleted sessions.
    pub include_deleted: bool,
    /// Include redacted documents with a redacted snippet.
    pub include_redacted: bool,
    /// Maximum hits returned (zero means the default 20).
    pub limit: usize,
}

impl SearchFilter {
    /// Build a workspace-scoped default filter with a 20-hit limit.
    #[must_use]
    pub fn for_workspace(workspace: impl Into<String>) -> Self {
        Self {
            workspace: workspace.into(),
            session_id: None,
            date_from_ms: None,
            date_to_ms: None,
            tool: None,
            status: None,
            include_archived: false,
            include_deleted: false,
            include_redacted: false,
            limit: 20,
        }
    }
}

/// One ranked search hit with an exact snippet and source link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchHit {
    /// Workspace/project scope.
    pub workspace: String,
    /// Session identifier.
    pub session_id: String,
    /// Event sequence.
    pub seq: u64,
    /// Timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// Document kind.
    pub kind: String,
    /// Optional tool name.
    pub tool: Option<String>,
    /// Optional status.
    pub status: Option<String>,
    /// Bounded snippet around the first matching term.
    pub snippet: String,
    /// Deterministic relevance score.
    pub score: u64,
    /// Stable session source link.
    pub source_link: String,
}

/// Incremental, serializable session search index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchIndex {
    /// Schema identifier.
    pub schema: String,
    #[serde(default)]
    documents: BTreeMap<String, SearchDocument>,
}

impl Default for SessionSearchIndex {
    fn default() -> Self {
        Self::new()
    }
}

fn doc_key(workspace: &str, session_id: &str, seq: u64, kind: &str) -> String {
    format!("{workspace}\u{1f}{session_id}\u{1f}{seq}\u{1f}{kind}")
}

fn session_prefix(workspace: &str, session_id: &str) -> String {
    format!("{workspace}\u{1f}{session_id}\u{1f}")
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn redact_secrets(text: &str) -> (String, bool) {
    let mut changed = false;
    let mut output = Vec::new();
    for token in text.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end_matches(char::is_whitespace);
        let suffix = &token[trimmed.len()..];
        let secret = trimmed.contains("sk-")
            || trimmed.contains("ghp_")
            || trimmed.contains("pair_")
            || trimmed.contains("atm_")
            || trimmed.contains("Bearer");
        if secret {
            changed = true;
            output.push(format!("[REDACTED]{suffix}"));
        } else {
            output.push(token.to_owned());
        }
    }
    (output.concat(), changed)
}

fn snippet(text: &str, term: &str, width: usize) -> String {
    let lower = text.to_lowercase();
    let Some(byte) = lower.find(term) else {
        return text.chars().take(width).collect();
    };
    let char_index = lower[..byte].chars().count();
    let start = char_index.saturating_sub(width / 3);
    let mut output: String = text.chars().skip(start).take(width).collect();
    if start > 0 {
        output.insert_str(0, "...");
    }
    if start + width < text.chars().count() {
        output.push_str("...");
    }
    output
}

fn matches_filter(document: &SearchDocument, filter: &SearchFilter) -> bool {
    if document.workspace != filter.workspace {
        return false;
    }
    if document.deleted && !filter.include_deleted {
        return false;
    }
    if document.archived && !filter.include_archived {
        return false;
    }
    if document.redacted && !filter.include_redacted {
        return false;
    }
    if filter
        .session_id
        .as_deref()
        .is_some_and(|session| session != document.session_id)
    {
        return false;
    }
    if filter
        .date_from_ms
        .is_some_and(|from| document.timestamp_ms < from)
        || filter
            .date_to_ms
            .is_some_and(|to| document.timestamp_ms > to)
    {
        return false;
    }
    if filter
        .tool
        .as_deref()
        .is_some_and(|tool| document.tool.as_deref() != Some(tool))
    {
        return false;
    }
    if filter
        .status
        .as_deref()
        .is_some_and(|status| document.status.as_deref() != Some(status))
    {
        return false;
    }
    true
}

/// Build one searchable document from a session event.
///
/// Only facts with searchable text or metadata are indexed; other events are
/// skipped. Secrets in the resulting text are redacted by upsert.
#[must_use]
pub fn document_from_event(
    workspace: &str,
    session_id: &str,
    event: &Event,
    session_status: Option<&str>,
) -> Option<SearchDocument> {
    let (kind, text, tool, status) = match &event.payload {
        Payload::SessionCreated { title, .. } => (
            "session",
            title.clone(),
            None,
            session_status.map(str::to_owned),
        ),
        Payload::PromptSubmitted { text, .. } => (
            "prompt",
            text.clone(),
            None,
            session_status.map(str::to_owned),
        ),
        Payload::ToolCallFinished {
            tool, ok, summary, ..
        } => (
            "tool_call",
            summary.clone(),
            Some(tool.clone()),
            Some(if *ok { "ok" } else { "failed" }.to_owned()),
        ),
        Payload::PermissionAsked { tool, reason, .. } => (
            "permission",
            reason.clone(),
            Some(tool.clone()),
            Some(String::from("asked")),
        ),
        Payload::PermissionAnswered { tool, allowed, .. } => (
            "permission",
            format!("{} {}", if *allowed { "allowed" } else { "denied" }, tool),
            Some(tool.clone()),
            Some(if *allowed { "allowed" } else { "denied" }.to_owned()),
        ),
        Payload::ErrorRecorded { code, message, .. } => (
            "failure",
            format!("{code}: {message}"),
            None,
            Some(String::from("error")),
        ),
        Payload::ContextCompacted { dropped, .. } => (
            "compaction",
            format!("context compacted; dropped {dropped} messages"),
            None,
            session_status.map(str::to_owned),
        ),
        Payload::ModelCallFinished {
            provider,
            model,
            stop_reason,
            ..
        } => (
            "model_call",
            format!("{provider} {model} {stop_reason}"),
            None,
            session_status.map(str::to_owned),
        ),
        _ => return None,
    };
    Some(SearchDocument {
        workspace: workspace.to_owned(),
        session_id: session_id.to_owned(),
        seq: event.seq.get(),
        timestamp_ms: u64::try_from(event.ts.millis().max(0)).unwrap_or(0),
        kind: kind.to_owned(),
        text,
        tool,
        status,
        archived: false,
        deleted: false,
        redacted: false,
    })
}

impl SessionSearchIndex {
    /// Rebuild one session's documents from its event log store.
    ///
    /// # Errors
    ///
    /// Returns a store error when reading the log fails or a schema error from
    /// invalid indexed documents.
    pub fn backfill_store(
        &mut self,
        workspace: &str,
        session_id: &str,
        store: &Store,
        session_status: Option<&str>,
    ) -> Result<usize, SearchError> {
        let events = store
            .read_all()
            .map_err(|error| SearchError::Store(error.to_string()))?;
        let documents: Vec<SearchDocument> = events
            .iter()
            .filter_map(|event| document_from_event(workspace, session_id, event, session_status))
            .collect();
        self.upsert_session(workspace, session_id, documents)
    }
}

impl SessionSearchIndex {
    /// Create an empty index.
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema: SEARCH_INDEX_SCHEMA.to_owned(),
            documents: BTreeMap::new(),
        }
    }

    /// Validate schema and document invariants.
    ///
    /// # Errors
    ///
    /// Returns a schema error for unsupported schema or malformed documents.
    pub fn validate(&self) -> Result<(), SearchError> {
        if self.schema != SEARCH_INDEX_SCHEMA {
            return Err(SearchError::Schema(format!(
                "unsupported schema {:?}",
                self.schema
            )));
        }
        for document in self.documents.values() {
            if document.workspace.trim().is_empty()
                || document.session_id.trim().is_empty()
                || document.kind.trim().is_empty()
            {
                return Err(SearchError::Schema(String::from(
                    "workspace, session_id and kind are required",
                )));
            }
        }
        Ok(())
    }

    /// Upsert one document, redacting secret-shaped tokens first.
    ///
    /// # Errors
    ///
    /// Refuses malformed workspace/session/kind fields.
    pub fn upsert(&mut self, mut document: SearchDocument) -> Result<bool, SearchError> {
        if document.workspace.trim().is_empty()
            || document.session_id.trim().is_empty()
            || document.kind.trim().is_empty()
        {
            return Err(SearchError::Schema(String::from(
                "workspace, session_id and kind are required",
            )));
        }
        let (clean, changed) = redact_secrets(&document.text);
        if changed {
            document.text = clean;
            document.redacted = true;
        }
        let key = doc_key(
            &document.workspace,
            &document.session_id,
            document.seq,
            &document.kind,
        );
        let changed = self
            .documents
            .get(&key)
            .is_none_or(|previous| previous != &document);
        self.documents.insert(key, document);
        Ok(changed)
    }

    /// Replace all index documents for one session, preserving other sessions.
    ///
    /// # Errors
    ///
    /// Returns validation errors from upserting replacement documents.
    pub fn upsert_session(
        &mut self,
        workspace: &str,
        session_id: &str,
        documents: impl IntoIterator<Item = SearchDocument>,
    ) -> Result<usize, SearchError> {
        let prefix = session_prefix(workspace, session_id);
        self.documents.retain(|key, _| !key.starts_with(&prefix));
        let mut count = 0;
        for mut document in documents {
            document.workspace.clear();
            document.workspace.push_str(workspace);
            document.session_id.clear();
            document.session_id.push_str(session_id);
            if self.upsert(document)? {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Mark every document of one session as archived.
    pub fn archive_session(&mut self, workspace: &str, session_id: &str) -> usize {
        let prefix = session_prefix(workspace, session_id);
        let mut count = 0;
        for (key, document) in &mut self.documents {
            if key.starts_with(&prefix) {
                document.archived = true;
                count += 1;
            }
        }
        count
    }

    /// Mark every document of one session as deleted.
    pub fn delete_session(&mut self, workspace: &str, session_id: &str) -> usize {
        let prefix = session_prefix(workspace, session_id);
        let mut count = 0;
        for (key, document) in &mut self.documents {
            if key.starts_with(&prefix) {
                document.deleted = true;
                count += 1;
            }
        }
        count
    }

    /// Redact all searchable text for one session while retaining metadata.
    pub fn redact_session(&mut self, workspace: &str, session_id: &str) -> usize {
        let prefix = session_prefix(workspace, session_id);
        let mut count = 0;
        for (key, document) in &mut self.documents {
            if key.starts_with(&prefix) {
                document.text = String::from("[REDACTED]");
                document.redacted = true;
                count += 1;
            }
        }
        count
    }

    /// Drop documents older than a retention cutoff timestamp.
    pub fn prune_before(&mut self, cutoff_ms: u64) -> usize {
        let before = self.documents.len();
        self.documents
            .retain(|_, document| document.timestamp_ms >= cutoff_ms);
        before - self.documents.len()
    }

    /// Remove all documents for one session from the index.
    pub fn remove_session(&mut self, workspace: &str, session_id: &str) -> usize {
        let prefix = session_prefix(workspace, session_id);
        let before = self.documents.len();
        self.documents.retain(|key, _| !key.starts_with(&prefix));
        before - self.documents.len()
    }

    /// Number of indexed documents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether the index has no documents.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Search workspace-scoped documents with deterministic ranking.
    #[must_use]
    pub fn search(&self, query: &str, filter: &SearchFilter) -> Vec<SearchHit> {
        let terms = tokenize(query);
        if terms.is_empty() || filter.workspace.trim().is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for document in self.documents.values() {
            if !matches_filter(document, filter) {
                continue;
            }
            let searchable = if document.redacted {
                format!(
                    "{} {} {} {}",
                    document.session_id,
                    document.kind,
                    document.tool.as_deref().unwrap_or(""),
                    document.status.as_deref().unwrap_or("")
                )
            } else {
                document.text.clone()
            };
            let lowered = searchable.to_lowercase();
            let mut score = 0_u64;
            let mut matched = true;
            for term in &terms {
                let count = lowered.matches(term).count() as u64;
                if count == 0 {
                    matched = false;
                    break;
                }
                score = score.saturating_add(count.saturating_mul(10));
            }
            if !matched {
                continue;
            }
            if lowered.contains(&query.to_lowercase()) {
                score = score.saturating_add(50);
            }
            let hit_snippet = if document.redacted {
                String::from("[REDACTED]")
            } else {
                snippet(&document.text, &terms[0], 160)
            };
            hits.push(SearchHit {
                workspace: document.workspace.clone(),
                session_id: document.session_id.clone(),
                seq: document.seq,
                timestamp_ms: document.timestamp_ms,
                kind: document.kind.clone(),
                tool: document.tool.clone(),
                status: document.status.clone(),
                snippet: hit_snippet,
                score,
                source_link: document.source_link(),
            });
        }
        hits.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| right.timestamp_ms.cmp(&left.timestamp_ms))
                .then_with(|| left.session_id.cmp(&right.session_id))
                .then_with(|| left.seq.cmp(&right.seq))
        });
        let limit = if filter.limit == 0 { 20 } else { filter.limit };
        hits.truncate(limit);
        hits
    }

    /// Serialize the index to deterministic JSON.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors when validation or serialization fails.
    pub fn to_json(&self) -> Result<String, SearchError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|error| SearchError::Json(error.to_string()))
    }

    /// Parse and validate a persisted index.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors for malformed or unsupported input.
    pub fn from_json(text: &str) -> Result<Self, SearchError> {
        let index: Self =
            serde_json::from_str(text).map_err(|error| SearchError::Json(error.to_string()))?;
        index.validate()?;
        Ok(index)
    }
}
