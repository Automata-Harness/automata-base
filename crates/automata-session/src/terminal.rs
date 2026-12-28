// SPDX-License-Identifier: MIT OR Apache-2.0
//! Per-Chat-Session terminal registry and identity rules.
//!
//! A Chat Session owns one default Python terminal named `main` created before
//! its first turn, plus model-chosen terminal ids matching
//! `[a-z][a-z0-9_-]{0,31}`. Ids are unique for the Chat Session lifetime and
//! are never reused; terminated ids become tombstones with reason, timestamp and
//! transcript reference. The registry is serializable so retired ids remain
//! retired across daemon restarts.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Registry serialization schema identifier.
pub const TERMINAL_REGISTRY_SCHEMA: &str = "automata.terminal-registry.v1";
/// Reserved id of the default Python terminal.
pub const MAIN_TERMINAL_ID: &str = "main";
/// Maximum terminal id length in bytes.
pub const MAX_TERMINAL_ID_BYTES: usize = 32;
/// Default maximum number of live terminals per Chat Session.
pub const DEFAULT_MAX_TERMINALS: usize = 16;
/// Default maximum purpose length in characters.
pub const DEFAULT_MAX_PURPOSE_CHARS: usize = 128;
/// Maximum tombstone reason length in characters.
pub const MAX_TOMBSTONE_REASON_CHARS: usize = 256;

/// Terminal registry refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalError {
    /// Id fails the slug grammar or is the reserved `main` id.
    InvalidId(String),
    /// A live terminal already uses the id.
    IdExists(String),
    /// The id was terminated earlier and is never reused.
    Terminated {
        /// Retired id.
        id: String,
        /// Recorded tombstone reason.
        reason: String,
    },
    /// No live or retired terminal has the id.
    NotFound(String),
    /// A caller that does not own the Chat Session tried to mutate state.
    ReadOnly {
        /// Caller Chat Session id.
        caller: String,
        /// Owning Chat Session id.
        owner: String,
    },
    /// Per-chat live terminal cap reached.
    LimitReached {
        /// Configured live terminal ceiling.
        limit: usize,
    },
    /// Invalid owner, purpose, reason or tombstone reference.
    InvalidArgument(String),
    /// Persisted JSON or schema failure.
    Json(String),
}

impl fmt::Display for TerminalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(detail) => write!(formatter, "terminal.invalid_id: {detail}"),
            Self::IdExists(id) => write!(formatter, "terminal.id_exists: {id}"),
            Self::Terminated { id, reason } => {
                write!(formatter, "terminal.terminated: {id}: {reason}")
            }
            Self::NotFound(id) => write!(formatter, "terminal.not_found: {id}"),
            Self::ReadOnly { caller, owner } => write!(
                formatter,
                "terminal.read_only: caller {caller} cannot mutate owner {owner}"
            ),
            Self::LimitReached { limit } => {
                write!(formatter, "terminal.limit_reached: limit {limit}")
            }
            Self::InvalidArgument(detail) => {
                write!(formatter, "terminal.invalid_argument: {detail}")
            }
            Self::Json(detail) => write!(formatter, "terminal.registry_json: {detail}"),
        }
    }
}

impl std::error::Error for TerminalError {}

/// Kind of terminal process host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalKind {
    /// Persistent no-shell Python interpreter.
    Python,
    /// Direct-argv program terminal (implementation follows in T-07).
    Program,
}

/// Closed terminal lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    /// Ready for a run.
    Idle,
    /// One run is active.
    Running,
    /// Program terminal exited naturally.
    Exited,
    /// Daemon restart invalidated a live terminal.
    Interrupted,
    /// Final retired state represented by a tombstone.
    Terminated,
}

/// Limits enforced by one Chat Session registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalLimits {
    /// Maximum live terminals in the Chat Session.
    #[serde(default = "default_max_terminals")]
    pub max_terminals: usize,
    /// Maximum purpose metadata length in characters.
    #[serde(default = "default_max_purpose_chars")]
    pub max_purpose_chars: usize,
}

const fn default_max_terminals() -> usize {
    DEFAULT_MAX_TERMINALS
}

const fn default_max_purpose_chars() -> usize {
    DEFAULT_MAX_PURPOSE_CHARS
}

impl Default for TerminalLimits {
    fn default() -> Self {
        Self {
            max_terminals: DEFAULT_MAX_TERMINALS,
            max_purpose_chars: DEFAULT_MAX_PURPOSE_CHARS,
        }
    }
}

/// One live terminal registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalRecord {
    /// Model-chosen terminal slug.
    pub id: String,
    /// Chat Session that owns the terminal.
    pub chat_session_id: String,
    /// Owning Chat Session id (derived from the registry, never client input).
    pub owner_chat_session_id: String,
    /// Terminal kind.
    pub kind: TerminalKind,
    /// Current lifecycle state.
    pub state: TerminalState,
    /// Bounded purpose metadata.
    #[serde(default)]
    pub purpose: String,
    /// Creation timestamp in milliseconds.
    pub created_at_ms: u64,
}

/// Retired terminal tombstone; ids are never reused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalTombstone {
    /// Retired id.
    pub id: String,
    /// Chat Session that owned the terminal.
    pub chat_session_id: String,
    /// Original terminal kind.
    pub kind: TerminalKind,
    /// Human-readable termination reason.
    pub reason: String,
    /// Termination timestamp in milliseconds.
    pub terminated_at_ms: u64,
    /// Transcript/journal reference retained for audit.
    pub transcript_ref: String,
}

/// Request to create one terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCreate {
    /// Model-chosen id; `main` is reserved for the default terminal.
    pub id: String,
    /// Terminal kind.
    pub kind: TerminalKind,
    /// Optional bounded purpose metadata.
    pub purpose: String,
}

impl TerminalCreate {
    /// Build a create request with empty purpose metadata.
    #[must_use]
    pub fn new(id: impl Into<String>, kind: TerminalKind) -> Self {
        Self {
            id: id.into(),
            kind,
            purpose: String::new(),
        }
    }

    /// Attach bounded purpose metadata to this request.
    #[must_use]
    pub fn with_purpose(mut self, purpose: impl Into<String>) -> Self {
        self.purpose = purpose.into();
        self
    }
}

/// Caller-scoped terminal status projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalStatus {
    /// Live terminal record.
    pub terminal: TerminalRecord,
    /// True when the caller is an observer rather than the owning Chat Session.
    pub read_only: bool,
}

/// Serializable per-Chat-Session terminal registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalRegistry {
    /// Schema identifier.
    pub schema: String,
    /// Owning Chat Session id.
    pub chat_session_id: String,
    /// Per-chat terminal limits.
    #[serde(default)]
    pub limits: TerminalLimits,
    /// Live terminals keyed by id.
    #[serde(default)]
    terminals: BTreeMap<String, TerminalRecord>,
    /// Retired tombstones keyed by id.
    #[serde(default)]
    tombstones: BTreeMap<String, TerminalTombstone>,
}

fn valid_chat_id(chat_session_id: &str) -> bool {
    !chat_session_id.trim().is_empty()
        && !chat_session_id.chars().any(char::is_control)
        && chat_session_id.len() <= 128
}

fn valid_terminal_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_TERMINAL_ID_BYTES {
        return false;
    }
    let mut bytes = id.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase()) {
        return false;
    }
    bytes.all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
    })
}

fn valid_purpose(purpose: &str, limit: usize) -> bool {
    purpose.chars().count() <= limit && !purpose.chars().any(char::is_control)
}

fn valid_reason(reason: &str) -> bool {
    !reason.trim().is_empty()
        && reason.chars().count() <= MAX_TOMBSTONE_REASON_CHARS
        && !reason.chars().any(char::is_control)
}

fn valid_transcript_ref(transcript_ref: &str) -> bool {
    !transcript_ref.trim().is_empty()
        && transcript_ref.len() <= 256
        && !transcript_ref.chars().any(char::is_control)
}

fn owner_matches(record: &TerminalRecord, owner: &str) -> bool {
    record.chat_session_id == owner && record.owner_chat_session_id == owner
}

impl TerminalRegistry {
    /// Create a registry for one Chat Session with the default `main` terminal.
    ///
    /// # Errors
    ///
    /// Returns an argument error when the owner id is empty, too long or has
    /// control characters.
    pub fn new(chat_session_id: &str, now_ms: u64) -> Result<Self, TerminalError> {
        Self::with_limits(chat_session_id, TerminalLimits::default(), now_ms)
    }

    /// Create a registry with explicit limits and the default `main` terminal.
    ///
    /// # Errors
    ///
    /// Returns an argument error for invalid owner/limits.
    pub fn with_limits(
        chat_session_id: &str,
        limits: TerminalLimits,
        now_ms: u64,
    ) -> Result<Self, TerminalError> {
        if !valid_chat_id(chat_session_id) {
            return Err(TerminalError::InvalidArgument(String::from(
                "chat_session_id must be non-empty, bounded and single-line",
            )));
        }
        if limits.max_terminals == 0 {
            return Err(TerminalError::InvalidArgument(String::from(
                "max_terminals must be at least 1",
            )));
        }
        if limits.max_purpose_chars == 0 || limits.max_purpose_chars > 512 {
            return Err(TerminalError::InvalidArgument(String::from(
                "max_purpose_chars must be 1..=512",
            )));
        }
        let main = TerminalRecord {
            id: String::from(MAIN_TERMINAL_ID),
            chat_session_id: chat_session_id.to_owned(),
            owner_chat_session_id: chat_session_id.to_owned(),
            kind: TerminalKind::Python,
            state: TerminalState::Idle,
            purpose: String::from("default python terminal"),
            created_at_ms: now_ms,
        };
        let mut terminals = BTreeMap::new();
        terminals.insert(String::from(MAIN_TERMINAL_ID), main);
        Ok(Self {
            schema: String::from(TERMINAL_REGISTRY_SCHEMA),
            chat_session_id: chat_session_id.to_owned(),
            limits,
            terminals,
            tombstones: BTreeMap::new(),
        })
    }

    /// Number of live terminals (including `main`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.terminals.len()
    }

    /// Whether no live terminal exists.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terminals.is_empty()
    }

    /// Look up one live terminal.
    #[must_use]
    pub fn terminal(&self, id: &str) -> Option<&TerminalRecord> {
        self.terminals.get(id)
    }

    /// Look up one retired tombstone.
    #[must_use]
    pub fn tombstone(&self, id: &str) -> Option<&TerminalTombstone> {
        self.tombstones.get(id)
    }

    /// Iterate live terminals in deterministic id order.
    pub fn terminals(&self) -> impl Iterator<Item = &TerminalRecord> {
        self.terminals.values()
    }

    /// Iterate retired tombstones in deterministic id order.
    pub fn tombstones(&self) -> impl Iterator<Item = &TerminalTombstone> {
        self.tombstones.values()
    }

    fn check_owner(&self, caller: &str) -> Result<(), TerminalError> {
        if caller == self.chat_session_id {
            Ok(())
        } else {
            Err(TerminalError::ReadOnly {
                caller: caller.to_owned(),
                owner: self.chat_session_id.clone(),
            })
        }
    }

    fn validate_new_id(&self, id: &str, pending: &BTreeSet<String>) -> Result<(), TerminalError> {
        if id == MAIN_TERMINAL_ID {
            return Err(TerminalError::InvalidId(String::from(
                "main is reserved for the default terminal",
            )));
        }
        if !valid_terminal_id(id) {
            return Err(TerminalError::InvalidId(format!(
                "id {id:?} must match [a-z][a-z0-9_-]{{0,31}}"
            )));
        }
        if let Some(tombstone) = self.tombstones.get(id) {
            return Err(TerminalError::Terminated {
                id: id.to_owned(),
                reason: tombstone.reason.clone(),
            });
        }
        if self.terminals.contains_key(id) || pending.contains(id) {
            return Err(TerminalError::IdExists(id.to_owned()));
        }
        Ok(())
    }

    /// Create one terminal owned by the caller.
    ///
    /// # Errors
    ///
    /// Refuses observer callers, reserved/invalid/duplicate/retired ids,
    /// malformed purpose metadata and the per-chat terminal cap.
    pub fn create(
        &mut self,
        caller_chat_session_id: &str,
        request: TerminalCreate,
        now_ms: u64,
    ) -> Result<TerminalRecord, TerminalError> {
        let mut created = self.create_many(caller_chat_session_id, [request], now_ms)?;
        created
            .pop()
            .ok_or_else(|| TerminalError::InvalidArgument(String::from("empty create result")))
    }

    /// Atomically create a batch of terminals in emitted order.
    ///
    /// Validation runs for every request before any terminal is inserted, so
    /// quota, duplicate, invalid-id or tombstone failures leave no partial
    /// terminal.
    ///
    /// # Errors
    ///
    /// Returns the first typed refusal without mutating the registry.
    pub fn create_many(
        &mut self,
        caller_chat_session_id: &str,
        requests: impl IntoIterator<Item = TerminalCreate>,
        now_ms: u64,
    ) -> Result<Vec<TerminalRecord>, TerminalError> {
        self.check_owner(caller_chat_session_id)?;
        let mut pending = BTreeSet::new();
        let mut staged = Vec::new();
        for request in requests {
            self.validate_new_id(&request.id, &pending)?;
            if !valid_purpose(&request.purpose, self.limits.max_purpose_chars) {
                return Err(TerminalError::InvalidArgument(format!(
                    "purpose for {} must be <= {} single-line characters",
                    request.id, self.limits.max_purpose_chars
                )));
            }
            pending.insert(request.id.clone());
            staged.push(request);
        }
        let next_len =
            self.terminals
                .len()
                .checked_add(staged.len())
                .ok_or(TerminalError::LimitReached {
                    limit: self.limits.max_terminals,
                })?;
        if next_len > self.limits.max_terminals {
            return Err(TerminalError::LimitReached {
                limit: self.limits.max_terminals,
            });
        }
        let mut created = Vec::with_capacity(staged.len());
        for request in staged {
            let record = TerminalRecord {
                id: request.id.clone(),
                chat_session_id: self.chat_session_id.clone(),
                owner_chat_session_id: self.chat_session_id.clone(),
                kind: request.kind,
                state: TerminalState::Idle,
                purpose: request.purpose,
                created_at_ms: now_ms,
            };
            self.terminals.insert(request.id, record.clone());
            created.push(record);
        }
        Ok(created)
    }

    /// Update owner-only purpose metadata.
    ///
    /// # Errors
    ///
    /// Refuses observers, invalid/invalid-argument purposes, unknown ids and
    /// retired ids.
    pub fn update_purpose(
        &mut self,
        caller_chat_session_id: &str,
        id: &str,
        purpose: &str,
    ) -> Result<TerminalStatus, TerminalError> {
        self.check_owner(caller_chat_session_id)?;
        if !valid_terminal_id(id) {
            return Err(TerminalError::InvalidId(format!("id {id:?} is invalid")));
        }
        if !valid_purpose(purpose, self.limits.max_purpose_chars) {
            return Err(TerminalError::InvalidArgument(format!(
                "purpose for {id} must be <= {} single-line characters",
                self.limits.max_purpose_chars
            )));
        }
        if let Some(tombstone) = self.tombstones.get(id) {
            return Err(TerminalError::Terminated {
                id: id.to_owned(),
                reason: tombstone.reason.clone(),
            });
        }
        let terminal = self
            .terminals
            .get_mut(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_owned()))?;
        purpose.clone_into(&mut terminal.purpose);
        Ok(TerminalStatus {
            terminal: terminal.clone(),
            read_only: false,
        })
    }

    /// Retire a live terminal into a tombstone; ids are never reused.
    ///
    /// # Errors
    ///
    /// Refuses observers, invalid/invalid-argument ids/reasons/references,
    /// unknown ids and already-retired ids.
    pub fn terminate(
        &mut self,
        caller_chat_session_id: &str,
        id: &str,
        reason: &str,
        transcript_ref: &str,
        now_ms: u64,
    ) -> Result<TerminalTombstone, TerminalError> {
        self.check_owner(caller_chat_session_id)?;
        if !valid_terminal_id(id) {
            return Err(TerminalError::InvalidId(format!("id {id:?} is invalid")));
        }
        if !valid_reason(reason) {
            return Err(TerminalError::InvalidArgument(String::from(
                "termination reason must be non-empty, <= 256 single-line characters",
            )));
        }
        if !valid_transcript_ref(transcript_ref) {
            return Err(TerminalError::InvalidArgument(String::from(
                "transcript_ref must be non-empty, <= 256 single-line characters",
            )));
        }
        if let Some(tombstone) = self.tombstones.get(id) {
            return Err(TerminalError::Terminated {
                id: id.to_owned(),
                reason: tombstone.reason.clone(),
            });
        }
        let terminal = self
            .terminals
            .remove(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_owned()))?;
        let tombstone = TerminalTombstone {
            id: id.to_owned(),
            chat_session_id: self.chat_session_id.clone(),
            kind: terminal.kind,
            reason: reason.to_owned(),
            terminated_at_ms: now_ms,
            transcript_ref: transcript_ref.to_owned(),
        };
        self.tombstones.insert(id.to_owned(), tombstone.clone());
        Ok(tombstone)
    }

    /// Return one caller-scoped terminal status projection.
    ///
    /// # Errors
    ///
    /// Refuses invalid, unknown or retired ids with typed errors.
    pub fn status(
        &self,
        caller_chat_session_id: &str,
        id: &str,
    ) -> Result<TerminalStatus, TerminalError> {
        if !valid_chat_id(caller_chat_session_id) {
            return Err(TerminalError::InvalidArgument(String::from(
                "caller chat_session_id is invalid",
            )));
        }
        if !valid_terminal_id(id) {
            return Err(TerminalError::InvalidId(format!("id {id:?} is invalid")));
        }
        if let Some(tombstone) = self.tombstones.get(id) {
            return Err(TerminalError::Terminated {
                id: id.to_owned(),
                reason: tombstone.reason.clone(),
            });
        }
        let terminal = self
            .terminals
            .get(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_owned()))?;
        Ok(TerminalStatus {
            terminal: terminal.clone(),
            read_only: caller_chat_session_id != self.chat_session_id,
        })
    }

    /// Return deterministic live-terminal projections for a caller.
    #[must_use]
    pub fn snapshot(&self, caller_chat_session_id: &str) -> Vec<TerminalStatus> {
        let read_only = caller_chat_session_id != self.chat_session_id;
        self.terminals
            .values()
            .map(|terminal| TerminalStatus {
                terminal: terminal.clone(),
                read_only,
            })
            .collect()
    }

    /// Serialize the registry to deterministic JSON after validating invariants.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors for malformed state.
    pub fn to_json(&self) -> Result<String, TerminalError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|error| TerminalError::Json(error.to_string()))
    }

    /// Parse a persisted registry and verify schema/invariants.
    ///
    /// # Errors
    ///
    /// Returns JSON/schema errors for malformed or unsupported input.
    pub fn from_json(text: &str) -> Result<Self, TerminalError> {
        let registry: Self =
            serde_json::from_str(text).map_err(|error| TerminalError::Json(error.to_string()))?;
        registry.validate()?;
        Ok(registry)
    }

    fn validate(&self) -> Result<(), TerminalError> {
        if self.schema != TERMINAL_REGISTRY_SCHEMA {
            return Err(TerminalError::Json(format!(
                "unsupported terminal registry schema {:?}",
                self.schema
            )));
        }
        if !valid_chat_id(&self.chat_session_id) {
            return Err(TerminalError::Json(String::from(
                "invalid chat_session_id in terminal registry",
            )));
        }
        if self.limits.max_terminals == 0
            || self.limits.max_purpose_chars == 0
            || self.limits.max_purpose_chars > 512
        {
            return Err(TerminalError::Json(String::from(
                "invalid terminal limits in registry",
            )));
        }
        if self.terminals.len() > self.limits.max_terminals {
            return Err(TerminalError::Json(String::from(
                "live terminal count exceeds configured limit",
            )));
        }
        for (id, record) in &self.terminals {
            if *id != record.id || !valid_terminal_id(id) || self.tombstones.contains_key(id) {
                return Err(TerminalError::Json(format!(
                    "live terminal entry {id:?} is inconsistent"
                )));
            }
            if !owner_matches(record, &self.chat_session_id) {
                return Err(TerminalError::Json(format!(
                    "live terminal {id:?} has inconsistent owner"
                )));
            }
            if record.state == TerminalState::Terminated {
                return Err(TerminalError::Json(format!(
                    "terminated terminal {id:?} must be a tombstone"
                )));
            }
            if !valid_purpose(&record.purpose, self.limits.max_purpose_chars) {
                return Err(TerminalError::Json(format!(
                    "live terminal {id:?} has invalid purpose"
                )));
            }
        }
        for (id, tombstone) in &self.tombstones {
            if *id != tombstone.id
                || !valid_terminal_id(id)
                || self.terminals.contains_key(id)
                || tombstone.chat_session_id != self.chat_session_id
            {
                return Err(TerminalError::Json(format!(
                    "terminal tombstone {id:?} is inconsistent"
                )));
            }
            if !valid_reason(&tombstone.reason) || !valid_transcript_ref(&tombstone.transcript_ref)
            {
                return Err(TerminalError::Json(format!(
                    "terminal tombstone {id:?} has invalid metadata"
                )));
            }
        }
        Ok(())
    }
}
