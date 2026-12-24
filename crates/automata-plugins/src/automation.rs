// SPDX-License-Identifier: MIT OR Apache-2.0
//! Durable scheduled, event and manual automations.
//!
//! Automations are validated schema-v1 records persisted in an owner-only
//! atomic JSON store under the workspace state root. The engine owns
//! deterministic schedule evaluation, idempotent occurrence ids, catch-up
//! policies, approval gates, rate and budget admission, bounded retries,
//! dead-letter disabling, run history and crash recovery.

pub mod time;

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{EVENT_TOPICS, HostEffect, validate_host_effect};

pub use time::{CronSpec, Zone};

/// Schema version written to the durable automation store.
pub const AUTOMATION_SCHEMA_VERSION: u32 = 1;
/// Maximum stored automations.
pub const MAX_AUTOMATIONS: usize = 128;
/// Maximum retained run history entries.
pub const MAX_RUN_HISTORY: usize = 256;
/// Maximum retained occurrence records.
pub const MAX_OCCURRENCES: usize = 512;
/// Maximum occurrences queued per tick or catch-up.
pub const MAX_CATCH_UP_PER_TICK: usize = 32;
/// Maximum pending occurrences executed per tick.
pub const MAX_RUNS_PER_TICK: usize = 32;
/// Maximum conditions on one automation.
pub const MAX_CONDITIONS: usize = 8;
/// Maximum serialized event payload accepted for event triggers.
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 16_384;

/// Automation engine error.
#[derive(Debug, thiserror::Error)]
pub enum AutomationError {
    /// Schema, trigger, action or policy validation failure.
    #[error("invalid automation: {0}")]
    Invalid(String),
    /// Unknown automation or occurrence id.
    #[error("automation not found: {0}")]
    NotFound(String),
    /// Policy or lifecycle refusal.
    #[error("automation refused: {0}")]
    Refused(String),
    /// Durable store failure.
    #[error("automation storage error: {0}")]
    Storage(String),
    /// Filesystem failure.
    #[error("automation IO error: {0}")]
    Io(#[from] std::io::Error),
}

fn default_enabled() -> bool {
    true
}

fn default_max_concurrency() -> u32 {
    1
}

fn default_timeout_ms() -> u64 {
    30_000
}

fn default_prompt_mode() -> String {
    String::from("queue")
}

/// Catch-up behavior when several schedule occurrences were missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatchUpPolicy {
    /// Discard all missed occurrences when more than one is due.
    #[default]
    Skip,
    /// Collapse a missed backlog into the latest occurrence.
    RunOnce,
    /// Enqueue every due occurrence up to a bounded per-tick cap.
    All,
}

/// Failure behavior after retries are exhausted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureAction {
    /// Disable the automation after the final failed attempt.
    #[default]
    Disable,
    /// Keep the automation enabled for future triggers.
    Keep,
}

/// Automation trigger schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    /// Fire only through explicit run-now actions.
    Manual,
    /// Fire every interval anchored at creation time.
    Interval {
        /// Interval seconds, `60..=31_536_000`.
        seconds: u64,
    },
    /// Fire on a five-field cron expression in a supported timezone.
    Cron {
        /// Five-field cron expression.
        expression: String,
        /// Supported timezone identifier.
        timezone: String,
    },
    /// Fire when a typed event matches topic and filters.
    Event {
        /// Closed event topic.
        topic: String,
        /// Optional dotted field equality filters.
        #[serde(default)]
        filters: BTreeMap<String, String>,
    },
}

/// Simple typed condition evaluated against event payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// Match one dotted payload field against a stringified value.
    FieldEquals {
        /// Dotted payload field path.
        field: String,
        /// Expected scalar value.
        value: String,
    },
}

/// Action executed by an automation occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Invoke a registered plugin command.
    PluginCommand {
        /// Command id.
        id: String,
        /// Context forwarded to the command.
        #[serde(default)]
        context: Value,
    },
    /// Invoke a registered plugin keybinding action.
    PluginAction {
        /// Action id.
        id: String,
        /// Context forwarded to the action.
        #[serde(default)]
        context: Value,
    },
    /// Submit a prompt to a session.
    Prompt {
        /// Prompt text.
        text: String,
        /// Optional target session id.
        #[serde(default)]
        session: Option<String>,
        /// Queue or immediate delivery mode.
        #[serde(default = "default_prompt_mode")]
        mode: String,
    },
    /// Apply one validated closed host effect.
    HostEffect {
        /// Typed host effect.
        effect: HostEffect,
    },
}

/// Authorization, concurrency, timeout, retry and quota policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationPolicy {
    /// Require an explicit approval before execution.
    #[serde(default)]
    pub requires_approval: bool,
    /// Maximum concurrently running occurrences for this automation.
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: u32,
    /// Execution timeout budget in milliseconds.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// Retries after the initial attempt, 0..=5.
    #[serde(default)]
    pub max_retries: u32,
    /// Maximum runs per UTC hour, 0 means unlimited.
    #[serde(default)]
    pub max_runs_per_hour: u32,
    /// Maximum tokens reserved per run, 0 means no token budget.
    #[serde(default)]
    pub max_tokens_per_run: u64,
    /// Behavior after retries are exhausted.
    #[serde(default)]
    pub on_failure: FailureAction,
}

impl Default for AutomationPolicy {
    fn default() -> Self {
        Self {
            requires_approval: false,
            max_concurrency: default_max_concurrency(),
            timeout_ms: default_timeout_ms(),
            max_retries: 0,
            max_runs_per_hour: 0,
            max_tokens_per_run: 0,
            on_failure: FailureAction::Disable,
        }
    }
}

/// Schema-v1 durable automation definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Automation {
    /// Stable automation id.
    pub id: String,
    /// Human name.
    pub name: String,
    /// Optional description.
    #[serde(default)]
    pub description: String,
    /// Enabled state.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Trigger definition.
    pub trigger: Trigger,
    /// Optional conditions.
    #[serde(default)]
    pub conditions: Vec<Condition>,
    /// Action definition.
    pub action: Action,
    /// Policy and quotas.
    #[serde(default)]
    pub policy: AutomationPolicy,
    /// Catch-up policy.
    #[serde(default)]
    pub catch_up: CatchUpPolicy,
    /// Creation timestamp in Unix milliseconds.
    #[serde(default)]
    pub created_ms: u64,
    /// Last update timestamp in Unix milliseconds.
    #[serde(default)]
    pub updated_ms: u64,
}

fn safe_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn bounded_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.contains('\0')
}

fn validate_dotted_field(field: &str) -> bool {
    !field.is_empty()
        && field.len() <= 64
        && field.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'_' | b'-')
                })
        })
}

/// Validate an automation definition atomically.
///
/// # Errors
///
/// Returns [`AutomationError::Invalid`] for malformed identifiers, triggers,
/// conditions, actions or policy bounds.
#[expect(
    clippy::too_many_lines,
    reason = "atomic schema validation checks every trigger, condition, action and policy field"
)]
pub fn validate_automation(automation: &Automation) -> Result<(), AutomationError> {
    let invalid = |message: String| AutomationError::Invalid(message);
    if !safe_id(&automation.id, 64) {
        return Err(invalid(String::from(
            "automation id must be 1..=64 lowercase identifier bytes",
        )));
    }
    if automation.name.trim().is_empty() || automation.name.len() > 128 {
        return Err(invalid(String::from(
            "automation name must be non-empty and at most 128 bytes",
        )));
    }
    if !bounded_text(&automation.description, 1_024) {
        return Err(invalid(String::from(
            "automation description exceeds 1024 bytes or contains NUL",
        )));
    }
    match &automation.trigger {
        Trigger::Manual => {}
        Trigger::Interval { seconds } => {
            if !(60..=31_536_000).contains(seconds) {
                return Err(invalid(String::from(
                    "interval seconds must be in 60..=31536000",
                )));
            }
        }
        Trigger::Cron {
            expression,
            timezone,
        } => {
            if let Err(reason) = CronSpec::parse(expression) {
                return Err(invalid(format!("cron expression: {reason}")));
            }
            if Zone::parse(timezone).is_none() {
                return Err(invalid(format!(
                    "unsupported timezone '{timezone}'; supported: {}",
                    Zone::supported().join(",")
                )));
            }
        }
        Trigger::Event { topic, filters } => {
            if !EVENT_TOPICS.contains(&topic.as_str()) {
                return Err(invalid(format!("unknown event topic '{topic}'")));
            }
            if filters.len() > 16 {
                return Err(invalid(String::from(
                    "event trigger allows at most 16 filters",
                )));
            }
            for (field, expected) in filters {
                if !validate_dotted_field(field) {
                    return Err(invalid(format!("invalid event filter field '{field}'")));
                }
                if !bounded_text(expected, 256) {
                    return Err(invalid(format!(
                        "event filter '{field}' value exceeds 256 bytes or contains NUL"
                    )));
                }
            }
        }
    }
    if automation.conditions.len() > MAX_CONDITIONS {
        return Err(invalid(format!(
            "automation allows at most {MAX_CONDITIONS} conditions"
        )));
    }
    for condition in &automation.conditions {
        let Condition::FieldEquals { field, value } = condition;
        if !validate_dotted_field(field) {
            return Err(invalid(format!("invalid condition field '{field}'")));
        }
        if !bounded_text(value, 256) {
            return Err(invalid(format!(
                "condition '{field}' value exceeds 256 bytes or contains NUL"
            )));
        }
    }
    match &automation.action {
        Action::PluginCommand { id, context } | Action::PluginAction { id, context } => {
            if !safe_id(id, 64) {
                return Err(invalid(String::from(
                    "plugin action id must be 1..=64 lowercase identifier bytes",
                )));
            }
            let size = serde_json::to_vec(context).map_or(usize::MAX, |bytes| bytes.len());
            if size > 4_096 {
                return Err(invalid(String::from(
                    "plugin action context exceeds 4096 bytes",
                )));
            }
        }
        Action::Prompt {
            text,
            session,
            mode,
        } => {
            if text.trim().is_empty() || !bounded_text(text, 4_096) {
                return Err(invalid(String::from(
                    "prompt text must be non-empty and at most 4096 bytes",
                )));
            }
            if let Some(session) = session
                && !safe_id(session, 128)
            {
                return Err(invalid(String::from(
                    "prompt session id is not a safe identifier",
                )));
            }
            if !matches!(mode.as_str(), "queue" | "next_round" | "send_now") {
                return Err(invalid(format!("unknown prompt mode '{mode}'")));
            }
        }
        Action::HostEffect { effect } => {
            validate_host_effect(effect)
                .map_err(|error| invalid(format!("host effect: {error}")))?;
        }
    }
    let policy = &automation.policy;
    if !(1..=8).contains(&policy.max_concurrency) {
        return Err(invalid(String::from("max_concurrency must be in 1..=8")));
    }
    if !(100..=300_000).contains(&policy.timeout_ms) {
        return Err(invalid(String::from("timeout_ms must be in 100..=300000")));
    }
    if policy.max_retries > 5 {
        return Err(invalid(String::from("max_retries must be in 0..=5")));
    }
    if policy.max_runs_per_hour > 1_000 {
        return Err(invalid(String::from(
            "max_runs_per_hour must be in 0..=1000",
        )));
    }
    if policy.max_tokens_per_run > 1_000_000 {
        return Err(invalid(String::from(
            "max_tokens_per_run must be in 0..=1000000",
        )));
    }
    Ok(())
}

/// Durable occurrence lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OccurrenceState {
    /// Waiting for execution or retry admission.
    Pending,
    /// Waiting for an explicit approval.
    PendingApproval,
    /// A retry after a failed attempt.
    Retry,
    /// Currently running; persisted before execution for crash recovery.
    Running,
    /// Completed successfully.
    Succeeded,
    /// Exhausted retries or failed permanently.
    Failed,
    /// Refused by approval, quota or budget policy.
    Denied,
    /// Skipped because the automation or plugin is disabled.
    Disabled,
}

/// Durable occurrence record with idempotent occurrence id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceRecord {
    /// Stable occurrence id derived from automation id and schedule event.
    pub id: String,
    /// Owning automation id.
    pub automation_id: String,
    /// Scheduled Unix millisecond timestamp.
    pub scheduled_ms: u64,
    /// Current lifecycle state.
    pub state: OccurrenceState,
    /// Attempts executed so far.
    #[serde(default)]
    pub attempts: u32,
    /// Whether approval has been granted.
    #[serde(default)]
    pub approved: bool,
    /// Optional approver label.
    #[serde(default)]
    pub approved_by: Option<String>,
    /// Bounded error or decision text.
    #[serde(default)]
    pub error: Option<String>,
    /// Trigger label for run history.
    #[serde(default)]
    pub trigger: String,
    /// Event payload retained only when needed for retry recovery.
    #[serde(default)]
    pub event_payload: Option<Value>,
}

/// Persisted run history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRun {
    /// Run id equal to the occurrence id for idempotency.
    pub id: String,
    /// Owning automation id.
    pub automation_id: String,
    /// Occurrence id.
    pub occurrence_id: String,
    /// Scheduled Unix millisecond timestamp.
    pub scheduled_ms: u64,
    /// Start timestamp when execution started.
    #[serde(default)]
    pub started_ms: Option<u64>,
    /// Finish timestamp when execution settled.
    #[serde(default)]
    pub finished_ms: Option<u64>,
    /// Status spelling.
    pub status: String,
    /// Attempt count.
    #[serde(default)]
    pub attempts: u32,
    /// Trigger label.
    #[serde(default)]
    pub trigger: String,
    /// Bounded textual output when present.
    #[serde(default)]
    pub output: Option<String>,
    /// Bounded error or decision text.
    #[serde(default)]
    pub error: Option<String>,
    /// Tokens consumed.
    #[serde(default)]
    pub tokens_used: u64,
}

/// Context supplied to an automation executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationContext {
    /// Automation id.
    pub automation_id: String,
    /// Occurrence id.
    pub occurrence_id: String,
    /// Run id (equal to occurrence id).
    pub run_id: String,
    /// Scheduled timestamp.
    pub scheduled_ms: u64,
    /// Trigger label.
    pub trigger: String,
    /// Optional event payload for event triggers.
    pub event_payload: Option<Value>,
}

/// Successful executor outcome with token usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptOutcome {
    /// Action output value.
    pub output: Value,
    /// Tokens consumed by the attempt.
    pub tokens_used: u64,
}

/// Host action executor used by the automation engine.
pub trait AutomationExecutor {
    /// Execute one admitted occurrence.
    ///
    /// # Errors
    ///
    /// Returns a bounded failure message for retries or dead-letter handling.
    fn execute(
        &self,
        automation: &Automation,
        context: &AutomationContext,
    ) -> Result<AttemptOutcome, String>;
}

impl<F> AutomationExecutor for F
where
    F: Fn(&Automation, &AutomationContext) -> Result<AttemptOutcome, String>,
{
    fn execute(
        &self,
        automation: &Automation,
        context: &AutomationContext,
    ) -> Result<AttemptOutcome, String> {
        self(automation, context)
    }
}

/// Summary of one tick, event dispatch or manual run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TickReport {
    /// Tick timestamp.
    pub now_ms: u64,
    /// Whether the engine was paused.
    pub paused: bool,
    /// Newly queued occurrences.
    pub queued: u32,
    /// Executions attempted.
    pub fired: u32,
    /// Successful executions.
    pub succeeded: u32,
    /// Permanently failed executions in this tick.
    pub failed: u32,
    /// Failed executions scheduled for retry.
    pub retried: u32,
    /// Occurrences refused by policy, quota or budget.
    pub refused: u32,
    /// Occurrences waiting for approval.
    pub awaiting_approval: u32,
    /// Missed occurrences discarded by catch-up policy.
    pub skipped_missed: u32,
    /// Automations or occurrences disabled in this tick.
    pub disabled: u32,
    /// Tokens reserved from the supplied budget.
    pub tokens_reserved: u64,
    /// Tokens consumed by settled attempts.
    pub tokens_used: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ScheduleState {
    last_check_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RateWindow {
    hour_start_ms: u64,
    count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedState {
    schema_version: u32,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    automations: BTreeMap<String, Automation>,
    #[serde(default)]
    occurrences: BTreeMap<String, OccurrenceRecord>,
    #[serde(default)]
    runs: VecDeque<AutomationRun>,
    #[serde(default)]
    schedule: BTreeMap<String, ScheduleState>,
    #[serde(default)]
    rates: BTreeMap<String, RateWindow>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            schema_version: AUTOMATION_SCHEMA_VERSION,
            paused: false,
            automations: BTreeMap::new(),
            occurrences: BTreeMap::new(),
            runs: VecDeque::new(),
            schedule: BTreeMap::new(),
            rates: BTreeMap::new(),
        }
    }
}

/// Current wall-clock Unix milliseconds.
#[must_use]
pub fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn bounded(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// Durable automation engine and scheduler store.
#[derive(Debug)]
pub struct AutomationEngine {
    root: PathBuf,
    state: PersistedState,
}

impl AutomationEngine {
    fn state_path(root: &Path) -> PathBuf {
        root.join("automations").join("state.json")
    }

    /// Open or create the durable store under a state root.
    ///
    /// # Errors
    ///
    /// Returns [`AutomationError`] when the state file is corrupt, has an
    /// unsupported schema version or cannot be read.
    pub fn open(state_root: &Path) -> Result<Self, AutomationError> {
        let path = Self::state_path(state_root);
        let mut state = if path.is_file() {
            let bytes = fs::read(&path)?;
            let state: PersistedState = serde_json::from_slice(&bytes).map_err(|error| {
                AutomationError::Storage(format!("invalid state json: {error}"))
            })?;
            if state.schema_version != AUTOMATION_SCHEMA_VERSION {
                return Err(AutomationError::Storage(format!(
                    "unsupported automation schema version {}",
                    state.schema_version
                )));
            }
            for automation in state.automations.values() {
                validate_automation(automation)
                    .map_err(|error| AutomationError::Storage(error.to_string()))?;
            }
            state
        } else {
            PersistedState::default()
        };
        state
            .runs
            .make_contiguous()
            .sort_by_key(|run| (run.scheduled_ms, run.id.clone()));
        let mut engine = Self {
            root: state_root.to_path_buf(),
            state,
        };
        if engine.recover_running() {
            engine.save()?;
        }
        Ok(engine)
    }

    /// Open the durable store or quarantine a corrupt file and start fresh.
    #[must_use]
    pub fn open_or_recover(state_root: &Path) -> Self {
        Self::open(state_root).unwrap_or_else(|_| {
            let path = Self::state_path(state_root);
            if path.is_file() {
                let _ = fs::rename(&path, path.with_extension("corrupt"));
            }
            let engine = Self {
                root: state_root.to_path_buf(),
                state: PersistedState::default(),
            };
            let _ = engine.save();
            engine
        })
    }

    /// Persist state atomically with owner-only permissions on Unix.
    ///
    /// # Errors
    ///
    /// Returns IO or storage errors from temp write, fsync or rename.
    pub fn save(&self) -> Result<(), AutomationError> {
        let path = Self::state_path(&self.root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&self.state)
            .map_err(|error| AutomationError::Storage(error.to_string()))?;
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }
        drop(file);
        fs::rename(&temp, &path)?;
        if let Some(parent) = path.parent()
            && let Ok(directory) = fs::File::open(parent)
        {
            let _ = directory.sync_all();
        }
        Ok(())
    }

    fn recover_running(&mut self) -> bool {
        let mut changed = false;
        let mut disable = Vec::new();
        let interruption = String::from("interrupted before completion");
        for occurrence in self.state.occurrences.values_mut() {
            if occurrence.state != OccurrenceState::Running {
                continue;
            }
            changed = true;
            let max_retries = self
                .state
                .automations
                .get(&occurrence.automation_id)
                .map_or(0, |automation| automation.policy.max_retries);
            if occurrence.attempts <= max_retries {
                occurrence.state = OccurrenceState::Retry;
                occurrence.error = Some(interruption.clone());
            } else {
                occurrence.state = OccurrenceState::Failed;
                occurrence.error = Some(interruption.clone());
                if let Some(automation) = self.state.automations.get(&occurrence.automation_id)
                    && automation.policy.on_failure == FailureAction::Disable
                {
                    disable.push(occurrence.automation_id.clone());
                }
            }
        }
        for run in &mut self.state.runs {
            if run.status == "running" || run.status == "retrying" {
                run.status = String::from("failed");
                run.error = Some(interruption.clone());
                changed = true;
            }
        }
        for id in disable {
            if let Some(automation) = self.state.automations.get_mut(&id) {
                automation.enabled = false;
            }
        }
        changed
    }

    /// List automations sorted by id.
    #[must_use]
    pub fn automations(&self) -> Vec<Automation> {
        self.state.automations.values().cloned().collect()
    }

    /// Fetch one automation.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Automation> {
        self.state.automations.get(id)
    }

    /// List persisted runs oldest to newest.
    #[must_use]
    pub fn runs(&self) -> Vec<AutomationRun> {
        self.state.runs.iter().cloned().collect()
    }

    /// List occurrences waiting for approval.
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<OccurrenceRecord> {
        self.state
            .occurrences
            .values()
            .filter(|occurrence| occurrence.state == OccurrenceState::PendingApproval)
            .cloned()
            .collect()
    }

    /// Whether the global engine is paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.state.paused
    }

    /// Create or replace one automation with validation and persistence.
    ///
    /// # Errors
    ///
    /// Refuses invalid definitions, too many automations and storage failures.
    pub fn upsert(&mut self, mut automation: Automation) -> Result<Automation, AutomationError> {
        validate_automation(&automation)?;
        let previous = self.state.automations.get(&automation.id).cloned();
        if previous.is_none() && self.state.automations.len() >= MAX_AUTOMATIONS {
            return Err(AutomationError::Refused(format!(
                "at most {MAX_AUTOMATIONS} automations may be stored"
            )));
        }
        if let Some(previous) = &previous {
            automation.created_ms = previous.created_ms;
            if automation.updated_ms == 0 {
                automation.updated_ms = previous.updated_ms;
            }
        }
        let trigger_changed = previous
            .as_ref()
            .is_some_and(|previous| previous.trigger != automation.trigger);
        if previous.is_none() {
            self.state.schedule.insert(
                automation.id.clone(),
                ScheduleState {
                    last_check_ms: automation.created_ms,
                },
            );
        } else if trigger_changed {
            self.state.schedule.insert(
                automation.id.clone(),
                ScheduleState {
                    last_check_ms: automation.updated_ms.max(automation.created_ms),
                },
            );
        }
        self.state
            .automations
            .insert(automation.id.clone(), automation.clone());
        self.save()?;
        Ok(automation)
    }

    /// Delete an automation by id.
    ///
    /// # Errors
    ///
    /// Returns storage errors; missing ids return false.
    pub fn remove(&mut self, id: &str) -> Result<bool, AutomationError> {
        let removed = self.state.automations.remove(id).is_some();
        if removed {
            self.state.schedule.remove(id);
            self.state.rates.remove(id);
            self.save()?;
        }
        Ok(removed)
    }

    /// Enable or disable one automation.
    ///
    /// # Errors
    ///
    /// Refuses unknown ids and storage errors.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<Automation, AutomationError> {
        let Some(automation) = self.state.automations.get_mut(id) else {
            return Err(AutomationError::NotFound(id.to_owned()));
        };
        automation.enabled = enabled;
        let updated = automation.clone();
        self.save()?;
        Ok(updated)
    }

    /// Pause the whole engine; ticks report paused without firing.
    ///
    /// # Errors
    ///
    /// Returns storage errors.
    pub fn pause(&mut self) -> Result<(), AutomationError> {
        self.state.paused = true;
        self.save()
    }

    /// Resume the whole engine.
    ///
    /// # Errors
    ///
    /// Returns storage errors.
    pub fn resume(&mut self) -> Result<(), AutomationError> {
        self.state.paused = false;
        self.save()
    }

    /// Fetch one occurrence by id.
    #[must_use]
    pub fn occurrence(&self, id: &str) -> Option<OccurrenceRecord> {
        self.state.occurrences.get(id).cloned()
    }

    /// Approve or deny one pending occurrence.
    ///
    /// # Errors
    ///
    /// Refuses unknown or non-pending approval ids and storage failures.
    pub fn approve_occurrence(
        &mut self,
        occurrence_id: &str,
        approve: bool,
    ) -> Result<OccurrenceRecord, AutomationError> {
        let Some(occurrence) = self.state.occurrences.get_mut(occurrence_id) else {
            return Err(AutomationError::NotFound(occurrence_id.to_owned()));
        };
        if occurrence.state != OccurrenceState::PendingApproval {
            return Err(AutomationError::Refused(format!(
                "occurrence {occurrence_id} is not awaiting approval"
            )));
        }
        if approve {
            occurrence.approved = true;
            occurrence.approved_by = Some(String::from("operator"));
            occurrence.state = OccurrenceState::Pending;
            occurrence.error = None;
        } else {
            occurrence.state = OccurrenceState::Denied;
            occurrence.error = Some(String::from("approval_denied"));
        }
        let updated = occurrence.clone();
        if let Some(run) = self
            .state
            .runs
            .iter_mut()
            .find(|run| run.id == occurrence_id)
        {
            if approve {
                run.status = String::from("approved");
                run.error = None;
            } else {
                run.status = String::from("denied");
                run.error = Some(String::from("approval_denied"));
            }
        }
        self.save()?;
        Ok(updated)
    }

    fn upsert_run(&mut self, run: AutomationRun) {
        self.state.runs.retain(|existing| existing.id != run.id);
        self.state.runs.push_back(run);
        while self.state.runs.len() > MAX_RUN_HISTORY {
            self.state.runs.pop_front();
        }
    }

    fn prune_occurrences(&mut self) {
        if self.state.occurrences.len() <= MAX_OCCURRENCES {
            return;
        }
        let mut keys: Vec<(u64, String)> = self
            .state
            .occurrences
            .iter()
            .map(|(id, occurrence)| (occurrence.scheduled_ms, id.clone()))
            .collect();
        keys.sort();
        let excess = self.state.occurrences.len().saturating_sub(MAX_OCCURRENCES);
        for (_, id) in keys.into_iter().take(excess) {
            self.state.occurrences.remove(&id);
        }
    }

    /// Run one automation now, executing immediately unless approval is needed.
    ///
    /// # Errors
    ///
    /// Refuses paused engines, unknown/disabled automations, duplicates and
    /// storage failures.
    pub fn run_now(
        &mut self,
        automation_id: &str,
        now_ms: u64,
        executor: &dyn AutomationExecutor,
        budget_tokens: Option<u64>,
    ) -> Result<TickReport, AutomationError> {
        if self.state.paused {
            return Err(AutomationError::Refused(String::from(
                "automation engine is paused",
            )));
        }
        let Some(automation) = self.state.automations.get(automation_id).cloned() else {
            return Err(AutomationError::NotFound(automation_id.to_owned()));
        };
        if !automation.enabled {
            return Err(AutomationError::Refused(format!(
                "automation {automation_id} is disabled"
            )));
        }
        let occurrence_id = format!("{automation_id}@manual@{now_ms}");
        if self.state.occurrences.contains_key(&occurrence_id) {
            return Err(AutomationError::Refused(format!(
                "manual occurrence {occurrence_id} already exists"
            )));
        }
        self.state.occurrences.insert(
            occurrence_id.clone(),
            OccurrenceRecord {
                id: occurrence_id,
                automation_id: automation_id.to_owned(),
                scheduled_ms: now_ms,
                state: OccurrenceState::Pending,
                attempts: 0,
                approved: false,
                approved_by: None,
                error: None,
                trigger: String::from("manual"),
                event_payload: None,
            },
        );
        self.prune_occurrences();
        let mut report = TickReport {
            now_ms,
            ..TickReport::default()
        };
        report.queued = 1;
        let mut budget = budget_tokens;
        self.process_pending(now_ms, executor, &mut budget, &mut report)?;
        self.save()?;
        Ok(report)
    }

    fn enqueue_due(
        &mut self,
        automation_id: &str,
        due: Vec<(String, u64)>,
        report: &mut TickReport,
    ) {
        for (id, scheduled_ms) in due {
            if self.state.occurrences.contains_key(&id) {
                continue;
            }
            self.state.occurrences.insert(
                id.clone(),
                OccurrenceRecord {
                    id,
                    automation_id: automation_id.to_owned(),
                    scheduled_ms,
                    state: OccurrenceState::Pending,
                    attempts: 0,
                    approved: false,
                    approved_by: None,
                    error: None,
                    trigger: String::from("schedule"),
                    event_payload: None,
                },
            );
            report.queued = report.queued.saturating_add(1);
        }
        self.prune_occurrences();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "cron and interval catch-up policies stay together for deterministic schedule evaluation"
    )]
    fn collect_due(
        &mut self,
        automation: &Automation,
        now_ms: u64,
        report: &mut TickReport,
    ) -> Vec<(String, u64)> {
        let last_check = self
            .state
            .schedule
            .get(&automation.id)
            .map_or(automation.created_ms, |state| state.last_check_ms);
        match &automation.trigger {
            Trigger::Cron {
                expression,
                timezone,
            } => {
                let Ok(spec) = CronSpec::parse(expression) else {
                    return Vec::new();
                };
                let Some(zone) = Zone::parse(timezone) else {
                    return Vec::new();
                };
                let mut all = Vec::new();
                let start_min = i64::try_from(last_check / 60_000).unwrap_or(0);
                let end_min = i64::try_from(now_ms / 60_000).unwrap_or(start_min);
                let capped_end = end_min.min(start_min.saturating_add(366 * 24 * 60));
                let mut seen = std::collections::BTreeSet::new();
                for minute in start_min..=capped_end {
                    let Some(minute_ms) = u64::try_from(minute.saturating_mul(60_000)).ok() else {
                        continue;
                    };
                    if minute_ms <= last_check || minute_ms > now_ms {
                        continue;
                    }
                    if !spec.matches(minute, zone) {
                        continue;
                    }
                    let wall = time::local_wall_key(minute, zone);
                    let key = format!("{}@cron@{}", automation.id, wall.replace('/', "_"));
                    if seen.insert(key.clone()) {
                        all.push((key, minute_ms));
                    }
                }
                let count = u32::try_from(all.len()).unwrap_or(u32::MAX);
                let selected = match automation.catch_up {
                    CatchUpPolicy::Skip => {
                        if count > 1 {
                            report.skipped_missed = report.skipped_missed.saturating_add(count);
                            Vec::new()
                        } else {
                            all
                        }
                    }
                    CatchUpPolicy::RunOnce => {
                        report.skipped_missed = report
                            .skipped_missed
                            .saturating_add(count.saturating_sub(1));
                        all.last().cloned().into_iter().collect()
                    }
                    CatchUpPolicy::All => {
                        if all.len() > MAX_CATCH_UP_PER_TICK {
                            report.skipped_missed = report.skipped_missed.saturating_add(
                                u32::try_from(all.len() - MAX_CATCH_UP_PER_TICK).unwrap_or(0),
                            );
                            all.truncate(MAX_CATCH_UP_PER_TICK);
                        }
                        all
                    }
                };
                self.state.schedule.insert(
                    automation.id.clone(),
                    ScheduleState {
                        last_check_ms: now_ms,
                    },
                );
                selected
            }
            Trigger::Interval { seconds } => {
                let interval_ms = seconds.saturating_mul(1_000);
                if interval_ms == 0 {
                    return Vec::new();
                }
                let anchor = automation.created_ms;
                if now_ms < anchor {
                    return Vec::new();
                }
                let start_k = if last_check < anchor {
                    1
                } else {
                    (last_check - anchor) / interval_ms + 1
                };
                let last_k = (now_ms - anchor) / interval_ms;
                if last_k < start_k {
                    self.state.schedule.insert(
                        automation.id.clone(),
                        ScheduleState {
                            last_check_ms: now_ms,
                        },
                    );
                    return Vec::new();
                }
                let count = last_k - start_k + 1;
                let make = |k: u64| {
                    let due_ms = anchor + k * interval_ms;
                    (format!("{}@interval@{due_ms}", automation.id), due_ms)
                };
                let selected = match automation.catch_up {
                    CatchUpPolicy::Skip => {
                        if count > 1 {
                            report.skipped_missed = report
                                .skipped_missed
                                .saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
                            Vec::new()
                        } else {
                            vec![make(start_k)]
                        }
                    }
                    CatchUpPolicy::RunOnce => {
                        report.skipped_missed = report
                            .skipped_missed
                            .saturating_add(u32::try_from(count - 1).unwrap_or(u32::MAX));
                        vec![make(last_k)]
                    }
                    CatchUpPolicy::All => {
                        let take = usize::try_from(count)
                            .unwrap_or(usize::MAX)
                            .min(MAX_CATCH_UP_PER_TICK);
                        if count > MAX_CATCH_UP_PER_TICK as u64 {
                            report.skipped_missed = report.skipped_missed.saturating_add(
                                u32::try_from(count - MAX_CATCH_UP_PER_TICK as u64).unwrap_or(0),
                            );
                        }
                        (start_k..start_k.saturating_add(take as u64))
                            .map(make)
                            .collect()
                    }
                };
                self.state.schedule.insert(
                    automation.id.clone(),
                    ScheduleState {
                        last_check_ms: now_ms,
                    },
                );
                selected
            }
            Trigger::Manual | Trigger::Event { .. } => Vec::new(),
        }
    }

    /// Evaluate due schedules and pending occurrences at a fake/real clock time.
    ///
    /// # Errors
    ///
    /// Propagates durable save failures.
    pub fn tick(
        &mut self,
        now_ms: u64,
        executor: &dyn AutomationExecutor,
        budget_tokens: Option<u64>,
    ) -> Result<TickReport, AutomationError> {
        let mut report = TickReport {
            now_ms,
            paused: self.state.paused,
            ..TickReport::default()
        };
        if self.state.paused {
            return Ok(report);
        }
        let ids: Vec<String> = self
            .state
            .automations
            .values()
            .filter(|automation| automation.enabled)
            .map(|automation| automation.id.clone())
            .collect();
        for id in ids {
            let Some(automation) = self.state.automations.get(&id).cloned() else {
                continue;
            };
            let due = self.collect_due(&automation, now_ms, &mut report);
            if !due.is_empty() {
                self.enqueue_due(&automation.id, due, &mut report);
            }
        }
        let mut budget = budget_tokens;
        self.process_pending(now_ms, executor, &mut budget, &mut report)?;
        self.save()?;
        Ok(report)
    }

    fn payload_matches(filters: &BTreeMap<String, String>, payload: &Value) -> bool {
        filters.iter().all(|(field, expected)| {
            payload_field(payload, field).is_some_and(|value| value_matches(value, expected))
        })
    }

    fn conditions_match(conditions: &[Condition], payload: &Value) -> bool {
        conditions.iter().all(|condition| match condition {
            Condition::FieldEquals { field, value } => {
                payload_field(payload, field).is_some_and(|actual| value_matches(actual, value))
            }
        })
    }

    /// Fire an event trigger with idempotent event id and run pending work.
    ///
    /// # Errors
    ///
    /// Refuses invalid event ids/topics/payloads and storage failures.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the public event API accepts an owned payload shared with occurrence records"
    )]
    pub fn fire_event(
        &mut self,
        event_id: &str,
        topic: &str,
        payload: Value,
        now_ms: u64,
        executor: &dyn AutomationExecutor,
        budget_tokens: Option<u64>,
    ) -> Result<TickReport, AutomationError> {
        if !EVENT_TOPICS.contains(&topic) {
            return Err(AutomationError::Invalid(format!(
                "unknown event topic '{topic}'"
            )));
        }
        if event_id.is_empty() || event_id.len() > 128 || event_id.chars().any(char::is_control) {
            return Err(AutomationError::Invalid(String::from(
                "event id must be 1..=128 non-control bytes",
            )));
        }
        let encoded = serde_json::to_vec(&payload)
            .map_err(|error| AutomationError::Invalid(error.to_string()))?;
        if encoded.len() > MAX_EVENT_PAYLOAD_BYTES {
            return Err(AutomationError::Invalid(format!(
                "event payload exceeds {MAX_EVENT_PAYLOAD_BYTES} bytes"
            )));
        }
        let mut report = TickReport {
            now_ms,
            paused: self.state.paused,
            ..TickReport::default()
        };
        if self.state.paused {
            return Ok(report);
        }
        let matches: Vec<String> = self
            .state
            .automations
            .values()
            .filter(|automation| automation.enabled)
            .filter(|automation| match &automation.trigger {
                Trigger::Event {
                    topic: trigger_topic,
                    filters,
                } => {
                    trigger_topic == topic
                        && Self::payload_matches(filters, &payload)
                        && Self::conditions_match(&automation.conditions, &payload)
                }
                _ => false,
            })
            .map(|automation| automation.id.clone())
            .collect();
        for automation_id in matches {
            let occurrence_id = format!("{automation_id}@event@{event_id}");
            if self.state.occurrences.contains_key(&occurrence_id) {
                continue;
            }
            self.state.occurrences.insert(
                occurrence_id.clone(),
                OccurrenceRecord {
                    id: occurrence_id,
                    automation_id,
                    scheduled_ms: now_ms,
                    state: OccurrenceState::Pending,
                    attempts: 0,
                    approved: false,
                    approved_by: None,
                    error: None,
                    trigger: format!("event:{topic}"),
                    event_payload: Some(payload.clone()),
                },
            );
            report.queued = report.queued.saturating_add(1);
        }
        self.prune_occurrences();
        let mut budget = budget_tokens;
        self.process_pending(now_ms, executor, &mut budget, &mut report)?;
        self.save()?;
        Ok(report)
    }

    #[expect(
        clippy::too_many_lines,
        clippy::redundant_clone,
        reason = "pending execution keeps approval, quota, budget, retry and crash-durable run accounting together"
    )]
    fn process_pending(
        &mut self,
        now_ms: u64,
        executor: &dyn AutomationExecutor,
        budget: &mut Option<u64>,
        report: &mut TickReport,
    ) -> Result<(), AutomationError> {
        let mut pending: Vec<(u64, String)> = self
            .state
            .occurrences
            .values()
            .filter(|occurrence| {
                matches!(
                    occurrence.state,
                    OccurrenceState::Pending | OccurrenceState::Retry
                )
            })
            .map(|occurrence| (occurrence.scheduled_ms, occurrence.id.clone()))
            .collect();
        pending.sort();
        let mut executed = 0usize;
        for (_, occurrence_id) in pending {
            if executed >= MAX_RUNS_PER_TICK {
                break;
            }
            let Some(occurrence) = self.state.occurrences.get(&occurrence_id).cloned() else {
                continue;
            };
            if !matches!(
                occurrence.state,
                OccurrenceState::Pending | OccurrenceState::Retry
            ) {
                continue;
            }
            let Some(automation) = self
                .state
                .automations
                .get(&occurrence.automation_id)
                .cloned()
            else {
                if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                    slot.state = OccurrenceState::Failed;
                    slot.error = Some(String::from("automation_missing"));
                }
                let run = AutomationRun {
                    id: occurrence_id.clone(),
                    automation_id: occurrence.automation_id.clone(),
                    occurrence_id: occurrence_id.clone(),
                    scheduled_ms: occurrence.scheduled_ms,
                    started_ms: None,
                    finished_ms: Some(now_ms),
                    status: String::from("failed"),
                    attempts: occurrence.attempts,
                    trigger: occurrence.trigger.clone(),
                    output: None,
                    error: Some(String::from("automation_missing")),
                    tokens_used: 0,
                };
                self.upsert_run(run);
                report.failed = report.failed.saturating_add(1);
                self.save()?;
                continue;
            };
            if !automation.enabled {
                if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                    slot.state = OccurrenceState::Disabled;
                    slot.error = Some(String::from("automation_disabled"));
                }
                let run = AutomationRun {
                    id: occurrence_id.clone(),
                    automation_id: automation.id.clone(),
                    occurrence_id: occurrence_id.clone(),
                    scheduled_ms: occurrence.scheduled_ms,
                    started_ms: None,
                    finished_ms: Some(now_ms),
                    status: String::from("disabled"),
                    attempts: occurrence.attempts,
                    trigger: occurrence.trigger.clone(),
                    output: None,
                    error: Some(String::from("automation_disabled")),
                    tokens_used: 0,
                };
                self.upsert_run(run);
                report.disabled = report.disabled.saturating_add(1);
                self.save()?;
                continue;
            }
            if automation.policy.requires_approval && !occurrence.approved {
                if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                    slot.state = OccurrenceState::PendingApproval;
                    slot.error = None;
                }
                let run = AutomationRun {
                    id: occurrence_id.clone(),
                    automation_id: automation.id.clone(),
                    occurrence_id: occurrence_id.clone(),
                    scheduled_ms: occurrence.scheduled_ms,
                    started_ms: None,
                    finished_ms: None,
                    status: String::from("awaiting_approval"),
                    attempts: occurrence.attempts,
                    trigger: occurrence.trigger.clone(),
                    output: None,
                    error: None,
                    tokens_used: 0,
                };
                self.upsert_run(run);
                report.awaiting_approval = report.awaiting_approval.saturating_add(1);
                self.save()?;
                continue;
            }
            let hour_start = (now_ms / 3_600_000) * 3_600_000;
            if automation.policy.max_runs_per_hour > 0 {
                let current = self
                    .state
                    .rates
                    .get(&automation.id)
                    .filter(|window| window.hour_start_ms == hour_start)
                    .map_or(0, |window| window.count);
                if current >= automation.policy.max_runs_per_hour {
                    if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                        slot.state = OccurrenceState::Denied;
                        slot.error = Some(String::from("quota_exceeded"));
                    }
                    let run = AutomationRun {
                        id: occurrence_id.clone(),
                        automation_id: automation.id.clone(),
                        occurrence_id: occurrence_id.clone(),
                        scheduled_ms: occurrence.scheduled_ms,
                        started_ms: None,
                        finished_ms: Some(now_ms),
                        status: String::from("denied"),
                        attempts: occurrence.attempts,
                        trigger: occurrence.trigger.clone(),
                        output: None,
                        error: Some(String::from("quota_exceeded")),
                        tokens_used: 0,
                    };
                    self.upsert_run(run);
                    report.refused = report.refused.saturating_add(1);
                    self.save()?;
                    continue;
                }
            }
            let running = self
                .state
                .occurrences
                .values()
                .filter(|item| {
                    item.automation_id == automation.id && item.state == OccurrenceState::Running
                })
                .count();
            if running >= automation.policy.max_concurrency as usize {
                continue;
            }
            let max_tokens = automation.policy.max_tokens_per_run;
            if max_tokens > 0
                && let Some(remaining) = budget.as_mut()
            {
                if *remaining < max_tokens {
                    if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                        slot.state = OccurrenceState::Denied;
                        slot.error = Some(String::from("budget_exceeded"));
                    }
                    let run = AutomationRun {
                        id: occurrence_id.clone(),
                        automation_id: automation.id.clone(),
                        occurrence_id: occurrence_id.clone(),
                        scheduled_ms: occurrence.scheduled_ms,
                        started_ms: None,
                        finished_ms: Some(now_ms),
                        status: String::from("denied"),
                        attempts: occurrence.attempts,
                        trigger: occurrence.trigger.clone(),
                        output: None,
                        error: Some(String::from("budget_exceeded")),
                        tokens_used: 0,
                    };
                    self.upsert_run(run);
                    report.refused = report.refused.saturating_add(1);
                    self.save()?;
                    continue;
                }
                *remaining -= max_tokens;
                report.tokens_reserved = report.tokens_reserved.saturating_add(max_tokens);
            }
            if automation.policy.max_runs_per_hour > 0 {
                let window = self
                    .state
                    .rates
                    .entry(automation.id.clone())
                    .or_insert_with(|| RateWindow {
                        hour_start_ms: hour_start,
                        count: 0,
                    });
                if window.hour_start_ms != hour_start {
                    window.hour_start_ms = hour_start;
                    window.count = 0;
                }
                window.count = window.count.saturating_add(1);
            }
            let attempts = occurrence.attempts.saturating_add(1);
            if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                slot.state = OccurrenceState::Running;
                slot.attempts = attempts;
                slot.error = None;
            }
            let run = AutomationRun {
                id: occurrence_id.clone(),
                automation_id: automation.id.clone(),
                occurrence_id: occurrence_id.clone(),
                scheduled_ms: occurrence.scheduled_ms,
                started_ms: Some(now_ms),
                finished_ms: None,
                status: String::from("running"),
                attempts,
                trigger: occurrence.trigger.clone(),
                output: None,
                error: None,
                tokens_used: 0,
            };
            self.upsert_run(run);
            self.save()?;
            let context = AutomationContext {
                automation_id: automation.id.clone(),
                occurrence_id: occurrence_id.clone(),
                run_id: occurrence_id.clone(),
                scheduled_ms: occurrence.scheduled_ms,
                trigger: occurrence.trigger.clone(),
                event_payload: occurrence.event_payload.clone(),
            };
            executed = executed.saturating_add(1);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                executor.execute(&automation, &context)
            }));
            match outcome {
                Ok(Ok(outcome)) => {
                    let used = outcome.tokens_used;
                    if max_tokens > 0
                        && let Some(remaining) = budget.as_mut()
                    {
                        let refund = max_tokens.saturating_sub(used.min(max_tokens));
                        *remaining = remaining.saturating_add(refund);
                    }
                    if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                        slot.state = OccurrenceState::Succeeded;
                        slot.error = None;
                    }
                    let output = bounded(&outcome.output.to_string(), 1_024);
                    self.upsert_run(AutomationRun {
                        id: occurrence_id.clone(),
                        automation_id: automation.id.clone(),
                        occurrence_id: occurrence_id.clone(),
                        scheduled_ms: occurrence.scheduled_ms,
                        started_ms: Some(now_ms),
                        finished_ms: Some(now_ms),
                        status: String::from("succeeded"),
                        attempts,
                        trigger: occurrence.trigger.clone(),
                        output: Some(output),
                        error: None,
                        tokens_used: used,
                    });
                    report.fired = report.fired.saturating_add(1);
                    report.succeeded = report.succeeded.saturating_add(1);
                    report.tokens_used = report.tokens_used.saturating_add(used);
                    self.save()?;
                }
                Ok(Err(error)) => {
                    if max_tokens > 0
                        && let Some(remaining) = budget.as_mut()
                    {
                        *remaining = remaining.saturating_add(max_tokens);
                    }
                    let error = bounded(&error, 512);
                    let retrying = attempts <= automation.policy.max_retries;
                    if retrying {
                        if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                            slot.state = OccurrenceState::Retry;
                            slot.error = Some(error.clone());
                        }
                        report.retried = report.retried.saturating_add(1);
                    } else {
                        if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                            slot.state = OccurrenceState::Failed;
                            slot.error = Some(error.clone());
                        }
                        if automation.policy.on_failure == FailureAction::Disable
                            && let Some(entry) = self.state.automations.get_mut(&automation.id)
                        {
                            entry.enabled = false;
                            report.disabled = report.disabled.saturating_add(1);
                        }
                        report.failed = report.failed.saturating_add(1);
                    }
                    self.upsert_run(AutomationRun {
                        id: occurrence_id.clone(),
                        automation_id: automation.id.clone(),
                        occurrence_id: occurrence_id.clone(),
                        scheduled_ms: occurrence.scheduled_ms,
                        started_ms: Some(now_ms),
                        finished_ms: Some(now_ms),
                        status: if retrying {
                            String::from("retrying")
                        } else {
                            String::from("failed")
                        },
                        attempts,
                        trigger: occurrence.trigger.clone(),
                        output: None,
                        error: Some(error),
                        tokens_used: 0,
                    });
                    report.fired = report.fired.saturating_add(1);
                    self.save()?;
                }
                Err(_panic) => {
                    if max_tokens > 0
                        && let Some(remaining) = budget.as_mut()
                    {
                        *remaining = remaining.saturating_add(max_tokens);
                    }
                    let error = String::from("executor panicked");
                    let retrying = attempts <= automation.policy.max_retries;
                    if let Some(slot) = self.state.occurrences.get_mut(&occurrence_id) {
                        slot.state = if retrying {
                            OccurrenceState::Retry
                        } else {
                            OccurrenceState::Failed
                        };
                        slot.error = Some(error.clone());
                    }
                    if retrying {
                        report.retried = report.retried.saturating_add(1);
                    } else {
                        if automation.policy.on_failure == FailureAction::Disable
                            && let Some(entry) = self.state.automations.get_mut(&automation.id)
                        {
                            entry.enabled = false;
                            report.disabled = report.disabled.saturating_add(1);
                        }
                        report.failed = report.failed.saturating_add(1);
                    }
                    self.upsert_run(AutomationRun {
                        id: occurrence_id.clone(),
                        automation_id: automation.id.clone(),
                        occurrence_id: occurrence_id.clone(),
                        scheduled_ms: occurrence.scheduled_ms,
                        started_ms: Some(now_ms),
                        finished_ms: Some(now_ms),
                        status: if retrying {
                            String::from("retrying")
                        } else {
                            String::from("failed")
                        },
                        attempts,
                        trigger: occurrence.trigger.clone(),
                        output: None,
                        error: Some(error),
                        tokens_used: 0,
                    });
                    report.fired = report.fired.saturating_add(1);
                    self.save()?;
                }
            }
        }
        Ok(())
    }

    /// Compute the next scheduled timestamp after one point in time.
    #[must_use]
    pub fn next_run_ms(&self, automation_id: &str, after_ms: u64) -> Option<u64> {
        let automation = self.state.automations.get(automation_id)?;
        if !automation.enabled {
            return None;
        }
        let last_check = self
            .state
            .schedule
            .get(automation_id)
            .map_or(automation.created_ms, |state| state.last_check_ms);
        let after = after_ms.max(last_check);
        match &automation.trigger {
            Trigger::Cron {
                expression,
                timezone,
            } => {
                let spec = CronSpec::parse(expression).ok()?;
                let zone = Zone::parse(timezone)?;
                let after_min = i64::try_from(after / 60_000).unwrap_or(0);
                let next = time::next_cron_minute(&spec, zone, after_min)?;
                u64::try_from(next.saturating_mul(60_000)).ok()
            }
            Trigger::Interval { seconds } => {
                let interval_ms = seconds.saturating_mul(1_000);
                if interval_ms == 0 {
                    return None;
                }
                if after < automation.created_ms {
                    return Some(automation.created_ms);
                }
                let k = (after - automation.created_ms) / interval_ms + 1;
                Some(
                    automation
                        .created_ms
                        .saturating_add(k.saturating_mul(interval_ms)),
                )
            }
            Trigger::Manual | Trigger::Event { .. } => None,
        }
    }

    /// Bounded snapshot for daemon/client automation management UI.
    #[must_use]
    pub fn snapshot_json(&self, now_ms: u64) -> Value {
        let automations: Vec<Value> = self
            .state
            .automations
            .values()
            .map(|automation| {
                let last_run = self
                    .state
                    .runs
                    .iter()
                    .rev()
                    .find(|run| run.automation_id == automation.id)
                    .cloned();
                let pending = self
                    .state
                    .occurrences
                    .values()
                    .filter(|occurrence| {
                        occurrence.automation_id == automation.id
                            && occurrence.state == OccurrenceState::PendingApproval
                    })
                    .count();
                json!({
                    "id": automation.id,
                    "name": automation.name,
                    "description": automation.description,
                    "enabled": automation.enabled,
                    "trigger": automation.trigger,
                    "conditions": automation.conditions,
                    "action": automation.action,
                    "policy": automation.policy,
                    "catch_up": automation.catch_up,
                    "created_ms": automation.created_ms,
                    "updated_ms": automation.updated_ms,
                    "next_run_ms": self.next_run_ms(&automation.id, now_ms),
                    "pending_approvals": pending,
                    "last_run": last_run,
                })
            })
            .collect();
        let approvals: Vec<OccurrenceRecord> = self
            .state
            .occurrences
            .values()
            .filter(|occurrence| occurrence.state == OccurrenceState::PendingApproval)
            .cloned()
            .collect();
        let runs: Vec<AutomationRun> = self.state.runs.iter().rev().take(50).cloned().collect();
        json!({
            "schema_version": AUTOMATION_SCHEMA_VERSION,
            "paused": self.state.paused,
            "automations": automations,
            "pending_approvals": approvals,
            "runs": runs,
            "counts": {
                "automations": self.state.automations.len(),
                "occurrences": self.state.occurrences.len(),
                "runs": self.state.runs.len(),
            }
        })
    }
}

fn payload_field<'a>(payload: &'a Value, field: &str) -> Option<&'a Value> {
    let mut current = payload;
    for segment in field.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

fn value_matches(value: &Value, expected: &str) -> bool {
    match value {
        Value::String(text) => text == expected,
        Value::Number(number) => number.to_string() == expected,
        Value::Bool(flag) => flag.to_string() == expected,
        Value::Null => expected == "null",
        _ => false,
    }
}
