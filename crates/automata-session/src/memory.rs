// SPDX-License-Identifier: MIT OR Apache-2.0
//! Explicit opt-in persistent memory with scopes, provenance, redaction and clear.
//!
//! Memory is disabled by default. Entries are scoped to session, workspace or
//! global and carry provenance plus confidence. Retrieval never crosses
//! workspaces/sessions according to scope, secret-shaped text is redacted before
//! persistence, and users can disable or clear memory explicitly.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Memory schema identifier.
pub const MEMORY_SCHEMA: &str = "automata.memory.v1";

/// Memory refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryError {
    /// Memory is disabled by policy.
    Disabled,
    /// The entry scope is not enabled by policy.
    ScopeDisabled,
    /// Entry fields/provenance/confidence are invalid.
    InvalidEntry(String),
    /// Entry capacity limit reached.
    Capacity,
    /// Serialization/schema failure.
    Json(String),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => write!(formatter, "memory is disabled by policy"),
            Self::ScopeDisabled => write!(formatter, "memory scope is disabled by policy"),
            Self::InvalidEntry(detail) => write!(formatter, "invalid memory entry: {detail}"),
            Self::Capacity => write!(formatter, "memory entry capacity reached"),
            Self::Json(detail) => write!(formatter, "memory JSON error: {detail}"),
        }
    }
}

impl std::error::Error for MemoryError {}

/// Memory lifetime scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    /// Visible only in the originating session.
    Session,
    /// Visible only within one workspace.
    Workspace,
    /// Explicitly allowed across workspaces.
    Global,
}

/// Opt-in memory policy; disabled by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryPolicy {
    /// Master opt-in switch.
    #[serde(default)]
    pub enabled: bool,
    /// Allowed scopes when enabled.
    #[serde(default = "default_scopes")]
    pub allowed_scopes: BTreeSet<MemoryScope>,
    /// Maximum retained entries.
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,
    /// Require session/seq provenance on entries.
    #[serde(default = "default_true")]
    pub require_provenance: bool,
    /// Optional retention window in days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<u32>,
}

const fn default_true() -> bool {
    true
}

fn default_scopes() -> BTreeSet<MemoryScope> {
    BTreeSet::from([
        MemoryScope::Session,
        MemoryScope::Workspace,
        MemoryScope::Global,
    ])
}

const fn default_max_entries() -> usize {
    1000
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_scopes: default_scopes(),
            max_entries: 1000,
            require_provenance: true,
            retention_days: None,
        }
    }
}

/// Provenance for a stored memory entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryProvenance {
    /// Originating session id.
    pub session_id: String,
    /// Originating event sequence.
    pub seq: u64,
    /// Creation timestamp in milliseconds.
    pub created_at_ms: u64,
    /// Confidence score 0..=100.
    pub confidence: u8,
}

/// One persisted memory entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEntry {
    /// Stable entry id.
    pub id: String,
    /// Lifetime scope.
    pub scope: MemoryScope,
    /// Workspace binding for session/workspace scopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Session binding for session scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Stored text, redacted before persistence.
    pub text: String,
    /// Optional tags for retrieval.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Provenance record.
    pub provenance: MemoryProvenance,
    /// Whether secret-shaped text was redacted.
    #[serde(default)]
    pub redacted: bool,
}

/// One retrieved memory match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMatch {
    /// Matching entry (already redacted).
    pub entry: MemoryEntry,
    /// Deterministic relevance score.
    pub score: u64,
    /// Bounded snippet.
    pub snippet: String,
}

/// Serializable explicit memory store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryStore {
    /// Schema identifier.
    pub schema: String,
    #[serde(default)]
    entries: BTreeMap<String, MemoryEntry>,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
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

fn validate_entry(entry: &MemoryEntry, policy: &MemoryPolicy) -> Result<(), MemoryError> {
    if entry.id.trim().is_empty() || entry.text.trim().is_empty() {
        return Err(MemoryError::InvalidEntry(String::from(
            "id and text are required",
        )));
    }
    if entry.provenance.session_id.trim().is_empty() {
        return Err(MemoryError::InvalidEntry(String::from(
            "provenance session_id is required",
        )));
    }
    if entry.provenance.confidence > 100 {
        return Err(MemoryError::InvalidEntry(String::from(
            "provenance confidence must be 0..=100",
        )));
    }
    if policy.require_provenance && entry.provenance.seq == 0 {
        return Err(MemoryError::InvalidEntry(String::from(
            "provenance seq must be non-zero",
        )));
    }
    match entry.scope {
        MemoryScope::Session => {
            if entry.session_id.as_deref().is_none_or(str::is_empty)
                || entry.workspace.as_deref().is_none_or(str::is_empty)
            {
                return Err(MemoryError::InvalidEntry(String::from(
                    "session scope requires workspace and session_id",
                )));
            }
        }
        MemoryScope::Workspace => {
            if entry.workspace.as_deref().is_none_or(str::is_empty) {
                return Err(MemoryError::InvalidEntry(String::from(
                    "workspace scope requires workspace",
                )));
            }
        }
        MemoryScope::Global => {}
    }
    Ok(())
}

impl MemoryStore {
    /// Create an empty memory store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema: MEMORY_SCHEMA.to_owned(),
            entries: BTreeMap::new(),
        }
    }

    /// Number of stored entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entries are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// List stored entries for inspection/management.
    pub fn entries(&self) -> impl Iterator<Item = &MemoryEntry> {
        self.entries.values()
    }

    /// Remember one entry under explicit opt-in policy, redacting secrets.
    ///
    /// # Errors
    ///
    /// Refuses disabled policy/scopes, malformed entries, expired retention and
    /// capacity overflow.
    pub fn remember(
        &mut self,
        mut entry: MemoryEntry,
        policy: &MemoryPolicy,
        now_ms: u64,
    ) -> Result<bool, MemoryError> {
        if !policy.enabled {
            return Err(MemoryError::Disabled);
        }
        if !policy.allowed_scopes.contains(&entry.scope) {
            return Err(MemoryError::ScopeDisabled);
        }
        validate_entry(&entry, policy)?;
        if let Some(days) = policy.retention_days {
            let age = now_ms.saturating_sub(entry.provenance.created_at_ms);
            if age > u64::from(days) * 86_400_000 {
                return Err(MemoryError::InvalidEntry(String::from(
                    "entry is older than retention policy",
                )));
            }
        }
        if !self.entries.contains_key(&entry.id) && self.entries.len() >= policy.max_entries {
            return Err(MemoryError::Capacity);
        }
        let (clean, redacted) = redact_secrets(&entry.text);
        if redacted {
            entry.text = clean;
            entry.redacted = true;
        }
        let changed = self
            .entries
            .get(&entry.id)
            .is_none_or(|previous| previous != &entry);
        self.entries.insert(entry.id.clone(), entry);
        Ok(changed)
    }

    /// Retrieve matching entries within the caller workspace/session scope.
    ///
    /// # Errors
    ///
    /// Returns schema/JSON errors only for malformed persisted state.
    #[must_use]
    pub fn retrieve(
        &self,
        query: &str,
        policy: &MemoryPolicy,
        workspace: &str,
        session_id: &str,
        now_ms: u64,
    ) -> Vec<MemoryMatch> {
        if !policy.enabled {
            return Vec::new();
        }
        let terms = tokenize(query);
        if terms.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for entry in self.entries.values() {
            if !policy.allowed_scopes.contains(&entry.scope) {
                continue;
            }
            let in_scope = match entry.scope {
                MemoryScope::Session => {
                    entry.workspace.as_deref() == Some(workspace)
                        && entry.session_id.as_deref() == Some(session_id)
                }
                MemoryScope::Workspace => entry.workspace.as_deref() == Some(workspace),
                MemoryScope::Global => true,
            };
            if !in_scope {
                continue;
            }
            if let Some(days) = policy.retention_days {
                let age = now_ms.saturating_sub(entry.provenance.created_at_ms);
                if age > u64::from(days) * 86_400_000 {
                    continue;
                }
            }
            let lowered = entry.text.to_lowercase();
            let tags = entry.tags.join(" ").to_lowercase();
            let mut score = 0_u64;
            let mut all_terms_present = true;
            for term in &terms {
                let count = lowered.matches(term).count() as u64;
                let tag_count = tags.matches(term).count() as u64;
                if count == 0 && tag_count == 0 {
                    all_terms_present = false;
                    break;
                }
                score = score
                    .saturating_add(count.saturating_mul(10))
                    .saturating_add(tag_count.saturating_mul(4));
            }
            if !all_terms_present {
                continue;
            }
            let snippet: String = entry.text.chars().take(160).collect();
            matches.push(MemoryMatch {
                entry: entry.clone(),
                score,
                snippet,
            });
        }
        matches.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| {
                    right
                        .entry
                        .provenance
                        .created_at_ms
                        .cmp(&left.entry.provenance.created_at_ms)
                })
                .then_with(|| left.entry.id.cmp(&right.entry.id))
        });
        matches
    }

    /// Remove one entry by id.
    pub fn delete(&mut self, id: &str) -> bool {
        self.entries.remove(id).is_some()
    }

    /// Clear entries in one scope, optionally narrowed by workspace/session.
    pub fn clear(
        &mut self,
        scope: MemoryScope,
        workspace: Option<&str>,
        session_id: Option<&str>,
    ) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| {
            if entry.scope != scope {
                return true;
            }
            if workspace.is_some_and(|value| entry.workspace.as_deref() != Some(value)) {
                return true;
            }
            if session_id.is_some_and(|value| entry.session_id.as_deref() != Some(value)) {
                return true;
            }
            false
        });
        before - self.entries.len()
    }

    /// Serialize the store to deterministic JSON.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors.
    pub fn to_json(&self) -> Result<String, MemoryError> {
        if self.schema != MEMORY_SCHEMA {
            return Err(MemoryError::Json(format!(
                "unsupported memory schema {:?}",
                self.schema
            )));
        }
        serde_json::to_string_pretty(self).map_err(|error| MemoryError::Json(error.to_string()))
    }

    /// Parse a persisted store and verify its schema.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors for malformed or unsupported input.
    pub fn from_json(text: &str) -> Result<Self, MemoryError> {
        let store: Self =
            serde_json::from_str(text).map_err(|error| MemoryError::Json(error.to_string()))?;
        if store.schema != MEMORY_SCHEMA {
            return Err(MemoryError::Json(format!(
                "unsupported memory schema {:?}",
                store.schema
            )));
        }
        Ok(store)
    }
}
