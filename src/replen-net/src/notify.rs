// SPDX-License-Identifier: MIT OR Apache-2.0
//! Notification rules, channel connectors, redaction, rate limits and audit.
//!
//! Notification settings are opt-in: the default document enables nothing and
//! names no channel. Every outbound delivery goes through the crate's SSRF-safe
//! HTTP client with a per-channel host allowlist, a strict address policy, a
//! response cap and a deadline. Secrets are resolved by the caller's credential
//! broker and are only placed in the channel's configured header; rendered
//! messages, audit records and errors pass through the secret redactor.
//!
//! The settings schema is versioned TOML (schema version 1) and is stored
//! atomically at mode 0600. Rules select event kinds, severity, session and one
//! channel; each rule can set strict or summary redaction, a message template,
//! a per-minute rate limit, quiet hours and retry attempts. Delivery writes a
//! secret-free JSON line to the delivery audit log.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::replen_secrets::Secret;
use serde::{Deserialize, Serialize};

use crate::replen_net::client::Client;
use crate::replen_net::ip::IpPolicy;
use crate::replen_net::mode::NetworkMode;
use crate::replen_net::policy::{AllowRule, Method, Policy};
use crate::replen_net::request::Request;
use crate::replen_net::resolve::Resolver;
use crate::replen_net::transport::Transport;

/// Notification settings schema version written by this build.
pub const NOTIFICATION_SCHEMA_VERSION: u32 = 1;
/// File name of the persisted settings inside the workspace state directory.
pub const SETTINGS_FILE: &str = "notifications.toml";
/// File name of the delivery audit log inside the workspace state directory.
pub const AUDIT_FILE: &str = "notifications-audit.log";

/// Current wall-clock milliseconds since the Unix epoch.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A refused notification operation with a stable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyError {
    /// The settings document or an action is malformed.
    Invalid(String),
    /// The settings file or audit file could not be read or written.
    Io(String),
    /// The settings name a schema version this build does not read.
    UnsupportedVersion(u32),
}

impl NotifyError {
    /// Stable machine-readable refusal code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "notify.invalid",
            Self::Io(_) => "notify.io",
            Self::UnsupportedVersion(_) => "notify.unsupported_version",
        }
    }
}

impl fmt::Display for NotifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(formatter, "invalid notification settings: {message}"),
            Self::Io(message) => write!(formatter, "notification storage failed: {message}"),
            Self::UnsupportedVersion(version) => write!(
                formatter,
                "unsupported notification schema version {version}; this build reads {NOTIFICATION_SCHEMA_VERSION}"
            ),
        }
    }
}

impl std::error::Error for NotifyError {}

/// The event kinds a notification rule can match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A permission request is waiting for an operator answer.
    PermissionAsked,
    /// An operator question is waiting for an answer.
    QuestionAsked,
    /// A turn finished successfully.
    TurnDone,
    /// A turn ended in an error.
    TurnError,
    /// The agent raised a one-way notification.
    NotifyRaised,
    /// A synthetic test notification.
    Test,
}

impl EventKind {
    /// Every event kind in stable order.
    pub const ALL: [Self; 6] = [
        Self::PermissionAsked,
        Self::QuestionAsked,
        Self::TurnDone,
        Self::TurnError,
        Self::NotifyRaised,
        Self::Test,
    ];

    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PermissionAsked => "permission_asked",
            Self::QuestionAsked => "question_asked",
            Self::TurnDone => "turn_done",
            Self::TurnError => "turn_error",
            Self::NotifyRaised => "notify_raised",
            Self::Test => "test",
        }
    }
}

/// A notification's severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational progress.
    #[default]
    Info,
    /// A warning needing attention.
    Warn,
    /// An error or failed run.
    Error,
}

impl Severity {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Warn => 1,
            Self::Error => 2,
        }
    }
}
/// How much event text a rule may render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionLevel {
    /// Event kind, severity, session, title, time and link only; no summary.
    #[default]
    Strict,
    /// Strict plus a redacted, bounded summary.
    Summary,
}

/// Quiet-hour window in UTC. Start equals end means all day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuietHours {
    /// First quiet UTC hour (0..=23).
    pub start_hour: u8,
    /// First active UTC hour (0..=23).
    pub end_hour: u8,
}

impl QuietHours {
    /// Whether a timestamp falls inside this quiet window.
    #[must_use]
    pub fn active_at(self, ts_ms: i64) -> bool {
        let hour = u8::try_from((ts_ms.div_euclid(1000) / 3600).rem_euclid(24)).unwrap_or(0);
        if self.start_hour == self.end_hour {
            return true;
        }
        if self.start_hour < self.end_hour {
            hour >= self.start_hour && hour < self.end_hour
        } else {
            hour >= self.start_hour || hour < self.end_hour
        }
    }
}

/// The supported notification channel formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    /// Generic JSON webhook.
    Webhook,
    /// Slack incoming webhook payload.
    Slack,
    /// Microsoft Teams incoming webhook `MessageCard` payload.
    Teams,
    /// Discord webhook payload.
    Discord,
    /// ntfy-style plain-text publish.
    Ntfy,
}

impl ChannelKind {
    /// Every channel kind.
    pub const ALL: [Self; 5] = [
        Self::Webhook,
        Self::Slack,
        Self::Teams,
        Self::Discord,
        Self::Ntfy,
    ];

    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Slack => "slack",
            Self::Teams => "teams",
            Self::Discord => "discord",
            Self::Ntfy => "ntfy",
        }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_rate() -> u32 {
    5
}

const fn default_attempts() -> u8 {
    3
}

const fn default_timeout_ms() -> u64 {
    10_000
}

fn default_template() -> String {
    String::from("{severity}: {event} on {session} - {title} {link}")
}

/// One outbound channel endpoint and its credential reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelConfig {
    /// Payload/connector format.
    pub kind: ChannelKind,
    /// HTTPS endpoint URL. Secrets belong in `credential`, never the URL.
    pub url: String,
    /// Whether the channel can be used. Defaults to true.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Credential-store provider/entry name, never the secret value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Header carrying the credential (default `Authorization`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_header: Option<String>,
    /// Prefix before the credential value (default `Bearer `).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_prefix: Option<String>,
    /// Per-exchange timeout in milliseconds.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// Environment variable name used to resolve `credential`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_env: Option<String>,
}

/// One routing rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Stable rule id.
    pub id: String,
    /// Whether the rule is active. Defaults to true.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Event kinds this rule matches; must be non-empty.
    pub events: Vec<EventKind>,
    /// Minimum severity; default `info`.
    #[serde(default)]
    pub severity_min: Severity,
    /// Optional exact session id filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_filter: Option<String>,
    /// Channel id in `settings.channels`.
    pub channel: String,
    /// Message template using closed placeholders.
    #[serde(default = "default_template")]
    pub template: String,
    /// Redaction level; defaults to strict.
    #[serde(default)]
    pub redaction: RedactionLevel,
    /// Maximum deliveries per rolling minute; 0 means unlimited.
    #[serde(default = "default_rate")]
    pub rate_limit_per_minute: u32,
    /// Optional per-rule quiet window in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<QuietHours>,
    /// Attempts per delivery on retryable failures (1..=5).
    #[serde(default = "default_attempts")]
    pub max_attempts: u8,
}

/// The complete versioned notification settings document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationSettings {
    /// Schema version; defaults to 1.
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    /// Master opt-in; defaults to false.
    #[serde(default)]
    pub enabled: bool,
    /// Global quiet window in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<QuietHours>,
    /// Channels by id.
    #[serde(default)]
    pub channels: BTreeMap<String, ChannelConfig>,
    /// Rules in evaluation order.
    #[serde(default)]
    pub rules: Vec<Rule>,
}

const fn schema_version() -> u32 {
    NOTIFICATION_SCHEMA_VERSION
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            schema_version: NOTIFICATION_SCHEMA_VERSION,
            enabled: false,
            quiet_hours: None,
            channels: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
}
const PLACEHOLDERS: [&str; 7] = [
    "event", "severity", "session", "title", "summary", "link", "time",
];

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn valid_header_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'-' | b'_'
                        | b'!'
                        | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'.'
                        | b'^'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn validate_template(template: &str) -> Result<(), String> {
    if template.trim().is_empty() || template.chars().count() > 512 {
        return Err(String::from(
            "template must be non-empty and at most 512 characters",
        ));
    }
    let mut rest = template;
    loop {
        let open = rest.find('{');
        let close = rest.find('}');
        if close.is_some() && (open.is_none() || close < open) {
            return Err(String::from("template has an unmatched }"));
        }
        let Some(start) = open else {
            break;
        };
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            return Err(String::from("template has an unmatched {"));
        };
        let name = &after[..end];
        if !PLACEHOLDERS.contains(&name) {
            return Err(format!(
                "template placeholder {{{name}}} is not one of {PLACEHOLDERS:?}"
            ));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

fn validate_hours(hours: QuietHours) -> Result<(), String> {
    if hours.start_hour > 23 || hours.end_hour > 23 {
        return Err(String::from(
            "quiet hour bounds must be between 0 and 23 inclusive",
        ));
    }
    Ok(())
}

fn validate_url(url: &str) -> Result<(), String> {
    if url.len() > 2048
        || url
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(String::from("channel url is malformed or too long"));
    }
    let parsed = url::Url::parse(url).map_err(|error| format!("channel url: {error}"))?;
    if parsed.scheme() != "https" {
        return Err(String::from("channel url must use https"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(String::from(
            "channel url must not embed userinfo; use a credential reference",
        ));
    }
    if parsed.host_str().is_none() {
        return Err(String::from("channel url has no host"));
    }
    if parsed.fragment().is_some() {
        return Err(String::from("channel url must not carry a fragment"));
    }
    Ok(())
}

impl NotificationSettings {
    /// Validate schema version, channels, rules and references.
    ///
    /// # Errors
    ///
    /// Returns [`NotifyError::Invalid`] naming the first bad field, or
    /// [`NotifyError::UnsupportedVersion`].
    pub fn validate(&self) -> Result<(), NotifyError> {
        if self.schema_version != NOTIFICATION_SCHEMA_VERSION {
            return Err(NotifyError::UnsupportedVersion(self.schema_version));
        }
        if let Some(hours) = self.quiet_hours {
            validate_hours(hours).map_err(NotifyError::Invalid)?;
        }
        for (id, channel) in &self.channels {
            Self::validate_channel(id, channel)?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for rule in &self.rules {
            Self::validate_rule(rule, &self.channels, &mut seen)?;
        }
        Ok(())
    }

    /// Validate one channel's id, URL and credential references.
    fn validate_channel(id: &str, channel: &ChannelConfig) -> Result<(), NotifyError> {
        if !valid_id(id) {
            return Err(NotifyError::Invalid(format!(
                "channel id '{id}' must match [A-Za-z0-9_.-]{{1,64}}"
            )));
        }
        validate_url(&channel.url)
            .map_err(|message| NotifyError::Invalid(format!("channel '{id}': {message}")))?;
        if let Some(name) = &channel.credential
            && (name.is_empty() || name.len() > 128)
        {
            return Err(NotifyError::Invalid(format!(
                "channel '{id}': credential reference is empty or too long"
            )));
        }
        if let Some(header) = &channel.credential_header
            && !valid_header_name(header)
        {
            return Err(NotifyError::Invalid(format!(
                "channel '{id}': credential_header '{header}' is not a valid HTTP header name"
            )));
        }
        if let Some(prefix) = &channel.credential_prefix
            && (prefix.len() > 64 || prefix.bytes().any(|byte| byte.is_ascii_control()))
        {
            return Err(NotifyError::Invalid(format!(
                "channel '{id}': credential_prefix is malformed or too long"
            )));
        }
        if let Some(env) = &channel.credential_env
            && (env.is_empty()
                || env.len() > 128
                || !env.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(NotifyError::Invalid(format!(
                "channel '{id}': credential_env is not an environment variable name"
            )));
        }
        if !(100..=60_000).contains(&channel.timeout_ms) {
            return Err(NotifyError::Invalid(format!(
                "channel '{id}': timeout_ms must be between 100 and 60000"
            )));
        }
        Ok(())
    }

    /// Validate one rule's id, event selection, channel and delivery policy.
    fn validate_rule<'a>(
        rule: &'a Rule,
        channels: &BTreeMap<String, ChannelConfig>,
        seen: &mut std::collections::BTreeSet<&'a str>,
    ) -> Result<(), NotifyError> {
        if !valid_id(&rule.id) {
            return Err(NotifyError::Invalid(format!(
                "rule id '{}' must match [A-Za-z0-9_.-]{{1,64}}",
                rule.id
            )));
        }
        if !seen.insert(rule.id.as_str()) {
            return Err(NotifyError::Invalid(format!(
                "duplicate rule id '{}'",
                rule.id
            )));
        }
        if rule.events.is_empty() {
            return Err(NotifyError::Invalid(format!(
                "rule '{}' must select at least one event kind",
                rule.id
            )));
        }
        let mut kinds = std::collections::BTreeSet::new();
        if !rule.events.iter().all(|kind| kinds.insert(*kind)) {
            return Err(NotifyError::Invalid(format!(
                "rule '{}' repeats an event kind",
                rule.id
            )));
        }
        if !channels.contains_key(&rule.channel) {
            return Err(NotifyError::Invalid(format!(
                "rule '{}' references unknown channel '{}'",
                rule.id, rule.channel
            )));
        }
        if let Some(session) = &rule.session_filter
            && (session.is_empty() || session.len() > 128)
        {
            return Err(NotifyError::Invalid(format!(
                "rule '{}': session_filter is empty or too long",
                rule.id
            )));
        }
        validate_template(&rule.template)
            .map_err(|message| NotifyError::Invalid(format!("rule '{}': {message}", rule.id)))?;
        if rule.rate_limit_per_minute > 600 {
            return Err(NotifyError::Invalid(format!(
                "rule '{}': rate_limit_per_minute must be at most 600",
                rule.id
            )));
        }
        if !(1..=5).contains(&rule.max_attempts) {
            return Err(NotifyError::Invalid(format!(
                "rule '{}': max_attempts must be between 1 and 5",
                rule.id
            )));
        }
        if let Some(hours) = rule.quiet_hours {
            validate_hours(hours).map_err(|message| {
                NotifyError::Invalid(format!("rule '{}': {message}", rule.id))
            })?;
        }
        Ok(())
    }

    /// Parse and validate a TOML notification settings document.
    ///
    /// # Errors
    ///
    /// Returns a parse or validation refusal.
    pub fn from_toml(text: &str) -> Result<Self, NotifyError> {
        let settings: Self =
            toml::from_str(text).map_err(|error| NotifyError::Invalid(format!("TOML: {error}")))?;
        settings.validate()?;
        Ok(settings)
    }

    /// Encode settings as pretty TOML.
    ///
    /// # Errors
    ///
    /// Returns a serialization refusal when the settings cannot be encoded.
    pub fn to_toml(&self) -> Result<String, NotifyError> {
        self.validate()?;
        toml::to_string_pretty(self)
            .map_err(|error| NotifyError::Invalid(format!("TOML encode: {error}")))
    }
}

/// Path of the settings file inside a state directory.
#[must_use]
pub fn settings_path(state_dir: &Path) -> PathBuf {
    state_dir.join(SETTINGS_FILE)
}

/// Path of the delivery audit log inside a state directory.
#[must_use]
pub fn audit_path(state_dir: &Path) -> PathBuf {
    state_dir.join(AUDIT_FILE)
}

/// Load settings from a state directory, returning the opt-in default when absent.
///
/// # Errors
///
/// Returns an I/O, parse or validation refusal.
pub fn load_settings(state_dir: &Path) -> Result<NotificationSettings, NotifyError> {
    let path = settings_path(state_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => NotificationSettings::from_toml(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(NotificationSettings::default())
        }
        Err(error) => Err(NotifyError::Io(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

/// Atomically write validated settings at mode 0600 under a mode 0700 directory.
///
/// # Errors
///
/// Returns a validation or I/O refusal.
pub fn save_settings(state_dir: &Path, settings: &NotificationSettings) -> Result<(), NotifyError> {
    let text = settings.to_toml()?;
    std::fs::create_dir_all(state_dir).map_err(|error| {
        NotifyError::Io(format!("cannot create {}: {error}", state_dir.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = settings_path(state_dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temporary = state_dir.join(format!(
        ".{SETTINGS_FILE}.{}.{stamp}.tmp",
        std::process::id()
    ));
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|error| {
                NotifyError::Io(format!("cannot create {}: {error}", temporary.display()))
            })?;
        file.write_all(text.as_bytes()).map_err(|error| {
            NotifyError::Io(format!("cannot write {}: {error}", temporary.display()))
        })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&temporary, &text).map_err(|error| {
            NotifyError::Io(format!("cannot write {}: {error}", temporary.display()))
        })?;
    }
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        NotifyError::Io(format!("cannot install {}: {error}", path.display()))
    })?;
    Ok(())
}
/// One notification event fanned out to matching rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvent {
    /// Stable event id used for delivery idempotency and audit correlation.
    pub id: String,
    /// Event kind.
    pub kind: EventKind,
    /// Severity.
    pub severity: Severity,
    /// Session id or name; the deep link references it.
    pub session: String,
    /// Short human title, redacted before rendering.
    pub title: String,
    /// Optional summary; rendered only for summary-redaction rules.
    pub summary: String,
    /// Deep link back to the session in the originating surface.
    pub deep_link: String,
    /// Event timestamp in milliseconds since the Unix epoch.
    pub ts_ms: i64,
}

impl NotificationEvent {
    /// Build an event with a derived id.
    #[must_use]
    pub fn new(
        kind: EventKind,
        severity: Severity,
        session: impl Into<String>,
        title: impl Into<String>,
        summary: impl Into<String>,
        deep_link: impl Into<String>,
        ts_ms: i64,
    ) -> Self {
        let session = session.into();
        let id = format!("{}:{session}:{ts_ms}", kind.as_str());
        Self {
            id,
            kind,
            severity,
            session,
            title: title.into(),
            summary: summary.into(),
            deep_link: deep_link.into(),
            ts_ms,
        }
    }

    /// Replace the derived event id.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

/// One audit line for a rule/channel decision or delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Timestamp in milliseconds since the Unix epoch.
    pub ts_ms: i64,
    /// Notification event id.
    pub event_id: String,
    /// Event kind.
    pub event: String,
    /// Rule id.
    pub rule: String,
    /// Channel id.
    pub channel: String,
    /// Stable outcome (`delivered`, `retry`, `refused`, `rate_limited`, `quiet_hours`, `cooldown`).
    pub outcome: String,
    /// HTTP status when one was received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Attempt count.
    pub attempts: u8,
    /// Stable reason; never contains rendered text, headers or secrets.
    pub reason: String,
}

/// Outcome of one rule evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryReport {
    /// Rule id.
    pub rule: String,
    /// Channel id.
    pub channel: String,
    /// Stable outcome.
    pub outcome: String,
    /// Attempts made.
    pub attempts: u8,
    /// HTTP status, when received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Stable reason.
    pub reason: String,
}

/// Report for one dispatched event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchReport {
    /// Event id.
    pub event_id: String,
    /// Whether the global notification switch is enabled.
    pub enabled: bool,
    /// Per-rule outcomes.
    pub deliveries: Vec<DeliveryReport>,
}

fn sanitize_field(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| {
            if ch == '\n' || ch == '\t' || ch.is_control() {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let bounded: String = cleaned.chars().take(max_chars).collect();
    crate::replen_secrets::redact(&bounded)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

/// Render one rule's message for an event with redaction and bounds applied.
#[must_use]
pub fn render_message(rule: &Rule, event: &NotificationEvent) -> String {
    let summary = match rule.redaction {
        RedactionLevel::Strict => String::new(),
        RedactionLevel::Summary => sanitize_field(&event.summary, 400),
    };
    let values: HashMap<&str, String> = HashMap::from([
        ("event", event.kind.as_str().to_owned()),
        ("severity", event.severity.as_str().to_owned()),
        ("session", sanitize_field(&event.session, 128)),
        ("title", sanitize_field(&event.title, 200)),
        ("summary", summary),
        ("link", sanitize_field(&event.deep_link, 512)),
        ("time", event.ts_ms.to_string()),
    ]);
    let mut out = String::new();
    let mut rest = rule.template.as_str();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        if let Some(value) = values.get(name) {
            out.push_str(value);
        } else {
            out.push('{');
            out.push_str(name);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    let rendered = crate::replen_secrets::redact(&out);
    truncate_chars(&rendered, 2_000)
}

fn json_body(value: &serde_json::Value) -> Result<Vec<u8>, NotifyError> {
    serde_json::to_vec(value)
        .map_err(|error| NotifyError::Invalid(format!("payload encode: {error}")))
}

fn payload_for(
    channel: &ChannelConfig,
    rule: &Rule,
    event: &NotificationEvent,
    message: &str,
) -> Result<(&'static str, Vec<u8>), NotifyError> {
    let event_name = event.kind.as_str();
    let title = sanitize_field(&event.title, 200);
    let session = sanitize_field(&event.session, 128);
    let link = sanitize_field(&event.deep_link, 512);
    let (content_type, body) = match channel.kind {
        ChannelKind::Webhook => (
            "application/json",
            json_body(&serde_json::json!({
                "id": event.id,
                "rule": rule.id,
                "event": event_name,
                "severity": event.severity.as_str(),
                "session": session,
                "title": title,
                "message": message,
                "deep_link": link,
                "ts_ms": event.ts_ms,
            }))?,
        ),
        ChannelKind::Slack => (
            "application/json",
            json_body(&serde_json::json!({ "text": message }))?,
        ),
        ChannelKind::Teams => (
            "application/json",
            json_body(&serde_json::json!({
                "@type": "MessageCard",
                "@context": "https://schema.org/extensions",
                "summary": message,
                "title": title,
                "text": message,
                "potentialAction": [{
                    "@type": "OpenUri",
                    "name": "Open session",
                    "targets": [{ "os": "default", "uri": link }]
                }]
            }))?,
        ),
        ChannelKind::Discord => (
            "application/json",
            json_body(&serde_json::json!({ "content": truncate_chars(message, 1_900) }))?,
        ),
        ChannelKind::Ntfy => ("text/plain; charset=utf-8", message.as_bytes().to_vec()),
    };
    Ok((content_type, body))
}

fn idempotency_key(rule: &Rule, event: &NotificationEvent) -> String {
    let raw = format!("replen:{}:{}", rule.id, event.id);
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ':' | '-' | '_' | '.'))
        .take(128)
        .collect()
}

/// Append one audit line at mode 0600.
///
/// # Errors
///
/// Returns [`NotifyError::Io`] when the state directory or log file cannot be
/// opened or written.
pub fn append_audit(state_dir: &Path, entry: &AuditEntry) -> Result<(), NotifyError> {
    std::fs::create_dir_all(state_dir).map_err(|error| {
        NotifyError::Io(format!("cannot create {}: {error}", state_dir.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = audit_path(state_dir);
    let line = serde_json::to_string(entry)
        .map_err(|error| NotifyError::Io(format!("audit encode: {error}")))?;
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| NotifyError::Io(format!("cannot open {}: {error}", path.display())))?;
        file.write_all(line.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .map_err(|error| {
                NotifyError::Io(format!("cannot write {}: {error}", path.display()))
            })?;
    }
    #[cfg(not(unix))]
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| NotifyError::Io(format!("cannot open {}: {error}", path.display())))?;
        writeln!(file, "{line}").map_err(|error| {
            NotifyError::Io(format!("cannot write {}: {error}", path.display()))
        })?;
    }
    Ok(())
}

/// Read recent audit entries, newest last, bounded by `limit`.
///
/// # Errors
///
/// Returns [`NotifyError::Io`] for unreadable files or malformed lines.
pub fn read_audit(state_dir: &Path, limit: usize) -> Result<Vec<AuditEntry>, NotifyError> {
    let path = audit_path(state_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(NotifyError::Io(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let mut entries = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry: AuditEntry = serde_json::from_str(line)
            .map_err(|error| NotifyError::Io(format!("malformed audit line: {error}")))?;
        entries.push(entry);
    }
    if entries.len() > limit {
        entries.drain(..entries.len() - limit);
    }
    Ok(entries)
}
/// Resolves a credential reference and optional environment hint for a channel.
pub type CredentialResolver<'a> = &'a dyn Fn(&str, Option<&str>) -> Result<Secret, String>;

/// Stateful dispatcher: settings, SSRF-safe transport, rate limits and audit.
#[derive(Clone)]
pub struct Dispatcher {
    settings: NotificationSettings,
    state_dir: PathBuf,
    transport: Option<Arc<dyn Transport>>,
    resolver: Option<Arc<dyn Resolver>>,
    ip_policy: IpPolicy,
    retry_backoff_ms: u64,
    rate: Arc<Mutex<HashMap<String, VecDeque<i64>>>>,
}

impl fmt::Debug for Dispatcher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Dispatcher")
            .field("settings", &self.settings)
            .field("state_dir", &self.state_dir)
            .field("retry_backoff_ms", &self.retry_backoff_ms)
            .finish_non_exhaustive()
    }
}

/// The fields of one delivery report and its audit row.
struct ReportFields<'a> {
    event: &'a NotificationEvent,
    rule: &'a Rule,
    outcome: &'a str,
    attempts: u8,
    status: Option<u16>,
    reason: String,
}

impl<'a> ReportFields<'a> {
    /// A delivery that was never attempted.
    fn refused(event: &'a NotificationEvent, rule: &'a Rule, reason: impl Into<String>) -> Self {
        Self {
            event,
            rule,
            outcome: "refused",
            attempts: 0,
            status: None,
            reason: reason.into(),
        }
    }

    /// A delivery skipped by a quiet window.
    fn quiet_hours(event: &'a NotificationEvent, rule: &'a Rule) -> Self {
        Self {
            event,
            rule,
            outcome: "quiet_hours",
            attempts: 0,
            status: None,
            reason: String::from("quiet_hours"),
        }
    }

    /// A delivery skipped by the rate limit.
    fn rate_limited(event: &'a NotificationEvent, rule: &'a Rule) -> Self {
        Self {
            event,
            rule,
            outcome: "rate_limited",
            attempts: 0,
            status: None,
            reason: String::from("rate_limit_per_minute"),
        }
    }

    /// A delivery that the channel accepted.
    fn delivered(
        event: &'a NotificationEvent,
        rule: &'a Rule,
        attempts: u8,
        status: Option<u16>,
    ) -> Self {
        Self {
            event,
            rule,
            outcome: "delivered",
            attempts,
            status,
            reason: String::from("http_ok"),
        }
    }

    /// A delivery attempt that ended in a refusal.
    fn attempted(
        event: &'a NotificationEvent,
        rule: &'a Rule,
        outcome: &'a str,
        attempts: u8,
        status: Option<u16>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            event,
            rule,
            outcome,
            attempts,
            status,
            reason: reason.into(),
        }
    }
}

/// Whether the rule is enabled and selects this event.
fn rule_matches(rule: &Rule, event: &NotificationEvent) -> bool {
    rule.enabled
        && rule.events.contains(&event.kind)
        && event.severity.rank() >= rule.severity_min.rank()
        && rule
            .session_filter
            .as_deref()
            .is_none_or(|wanted| wanted == event.session)
}

impl Dispatcher {
    /// Build a dispatcher for validated settings and a state directory.
    ///
    /// # Errors
    ///
    /// Returns [`NotifyError::Invalid`] when settings do not validate.
    pub fn new(
        settings: NotificationSettings,
        state_dir: impl Into<PathBuf>,
    ) -> Result<Self, NotifyError> {
        settings.validate()?;
        Ok(Self {
            settings,
            state_dir: state_dir.into(),
            transport: None,
            resolver: None,
            ip_policy: IpPolicy::strict(),
            retry_backoff_ms: 200,
            rate: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Current settings.
    #[must_use]
    pub const fn settings(&self) -> &NotificationSettings {
        &self.settings
    }

    /// Replace and validate the settings.
    ///
    /// # Errors
    ///
    /// Returns a validation refusal and keeps the old settings unchanged.
    pub fn replace_settings(&mut self, settings: NotificationSettings) -> Result<(), NotifyError> {
        settings.validate()?;
        self.settings = settings;
        Ok(())
    }

    /// Replace the HTTP transport (tests and custom wiring).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn Transport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Replace the DNS resolver.
    #[must_use]
    pub fn with_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Replace the IP policy (loopback is intended for local test listeners only).
    #[must_use]
    pub const fn with_ip_policy(mut self, policy: IpPolicy) -> Self {
        self.ip_policy = policy;
        self
    }

    /// Set the retry backoff step in milliseconds (0 disables sleeping).
    #[must_use]
    pub const fn with_retry_backoff_ms(mut self, milliseconds: u64) -> Self {
        self.retry_backoff_ms = milliseconds;
        self
    }

    fn build_client(
        &self,
        channel: &ChannelConfig,
        credential: Option<&Secret>,
    ) -> Result<Client, NotifyError> {
        let parsed = url::Url::parse(&channel.url)
            .map_err(|error| NotifyError::Invalid(format!("channel url: {error}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| NotifyError::Invalid(String::from("channel url has no host")))?;
        let mut allow = AllowRule::host(host)
            .map_err(|error| NotifyError::Invalid(format!("channel host: {error}")))?;
        if let Some(port) = parsed.port() {
            allow = allow.port(port);
        }
        let policy = Policy::deny_all()
            .allow(allow)
            .allow_method(Method::Post)
            .with_max_redirects(2)
            .with_max_request_bytes(65_536)
            .with_max_response_bytes(65_536)
            .with_deadline(std::time::Duration::from_millis(channel.timeout_ms));
        let mut client = Client::new(
            policy,
            NetworkMode::On,
            self.state_dir.join("notification-bodies"),
        )
        .map_err(|error| NotifyError::Io(error.to_string()))?
        .with_ip_policy(self.ip_policy)
        .with_deadline(std::time::Duration::from_millis(channel.timeout_ms));
        if let Some(transport) = &self.transport {
            client = client.with_shared_transport(Arc::clone(transport));
        }
        if let Some(resolver) = &self.resolver {
            client = client.with_shared_resolver(Arc::clone(resolver));
        }
        if let Some(secret) = credential {
            client = client.with_credential(secret);
        }
        Ok(client)
    }

    fn record(&self, entry: &AuditEntry) {
        let _ = append_audit(&self.state_dir, entry);
    }

    fn report(&self, fields: ReportFields<'_>) -> DeliveryReport {
        let ReportFields {
            event,
            rule,
            outcome,
            attempts,
            status,
            reason,
        } = fields;
        self.record(&AuditEntry {
            ts_ms: event.ts_ms,
            event_id: event.id.clone(),
            event: event.kind.as_str().to_owned(),
            rule: rule.id.clone(),
            channel: rule.channel.clone(),
            outcome: outcome.to_owned(),
            status,
            attempts,
            reason: reason.clone(),
        });
        DeliveryReport {
            rule: rule.id.clone(),
            channel: rule.channel.clone(),
            outcome: outcome.to_owned(),
            attempts,
            status,
            reason,
        }
    }

    /// Dispatch one event to every matching rule.
    #[must_use]
    pub fn dispatch(
        &self,
        event: &NotificationEvent,
        credentials: CredentialResolver<'_>,
    ) -> DispatchReport {
        let mut deliveries = Vec::new();
        if !self.settings.enabled {
            return DispatchReport {
                event_id: event.id.clone(),
                enabled: false,
                deliveries,
            };
        }
        for rule in &self.settings.rules {
            if !rule_matches(rule, event) {
                continue;
            }
            let Some(channel) = self.settings.channels.get(&rule.channel) else {
                deliveries.push(self.report(ReportFields::refused(event, rule, "unknown_channel")));
                continue;
            };
            if !channel.enabled {
                deliveries.push(self.report(ReportFields::refused(
                    event,
                    rule,
                    "channel_disabled",
                )));
                continue;
            }
            if let Some(report) = self.skip_report(event, rule) {
                deliveries.push(report);
                continue;
            }
            if let Some(report) = self.deliver(event, rule, channel, credentials) {
                deliveries.push(report);
            }
        }
        DispatchReport {
            event_id: event.id.clone(),
            enabled: true,
            deliveries,
        }
    }

    /// The quiet-hours or rate-limit report that skips this rule, if any.
    fn skip_report(&self, event: &NotificationEvent, rule: &Rule) -> Option<DeliveryReport> {
        let quiet = self
            .settings
            .quiet_hours
            .is_some_and(|hours| hours.active_at(event.ts_ms))
            || rule
                .quiet_hours
                .is_some_and(|hours| hours.active_at(event.ts_ms));
        if quiet {
            return Some(self.report(ReportFields::quiet_hours(event, rule)));
        }
        if !self.allow_rate(rule, event) {
            return Some(self.report(ReportFields::rate_limited(event, rule)));
        }
        None
    }

    /// Deliver one event to one matching rule.
    fn deliver(
        &self,
        event: &NotificationEvent,
        rule: &Rule,
        channel: &ChannelConfig,
        credentials: CredentialResolver<'_>,
    ) -> Option<DeliveryReport> {
        let message = render_message(rule, event);
        let credential = if let Some(name) = &channel.credential {
            match credentials(name, channel.credential_env.as_deref()) {
                Ok(secret) => Some(secret),
                Err(reason) => {
                    return Some(self.report(ReportFields::refused(
                        event,
                        rule,
                        format!("credential:{reason}"),
                    )));
                }
            }
        } else {
            None
        };
        let (content_type, body) = match payload_for(channel, rule, event, &message) {
            Ok(payload) => payload,
            Err(error) => {
                return Some(self.report(ReportFields::refused(event, rule, error.code())));
            }
        };
        let mut request = Request::new(Method::Post, &channel.url)
            .header("Content-Type", content_type)
            .header("User-Agent", "replen-notify/0.1")
            .header("Idempotency-Key", &idempotency_key(rule, event))
            .body(body);
        if let Some(secret) = &credential {
            let name = channel
                .credential_header
                .as_deref()
                .unwrap_or("Authorization");
            let prefix = channel.credential_prefix.as_deref().unwrap_or("Bearer ");
            let mut value = String::with_capacity(prefix.len() + secret.len());
            value.push_str(prefix);
            value.push_str(secret.expose());
            request = request.header(name, &value);
        }
        if request.refused_headers() > 0 {
            return Some(self.report(ReportFields::refused(event, rule, "invalid_header")));
        }
        let client = match self.build_client(channel, credential.as_ref()) {
            Ok(client) => client,
            Err(error) => {
                return Some(self.report(ReportFields::refused(event, rule, error.code())));
            }
        };
        self.deliver_with_retries(event, rule, &client, &request)
    }

    /// Send one request, retrying the statuses and errors the rule permits.
    fn deliver_with_retries(
        &self,
        event: &NotificationEvent,
        rule: &Rule,
        client: &Client,
        request: &Request,
    ) -> Option<DeliveryReport> {
        let mut attempts = 0u8;
        while attempts < rule.max_attempts {
            attempts = attempts.saturating_add(1);
            match client.send(request) {
                Ok(response) => {
                    let status = response.status();
                    let _ = std::fs::remove_file(response.body().path());
                    if (200..300).contains(&status) {
                        return Some(self.report(ReportFields::delivered(
                            event,
                            rule,
                            attempts,
                            Some(status),
                        )));
                    }
                    let retryable = status == 429 || (500..600).contains(&status);
                    if retryable && attempts < rule.max_attempts {
                        self.record_retry(
                            event,
                            rule,
                            Some(status),
                            attempts,
                            format!("http_{status}"),
                        );
                        self.backoff(attempts);
                        continue;
                    }
                    return Some(self.report(ReportFields::attempted(
                        event,
                        rule,
                        "refused",
                        attempts,
                        Some(status),
                        format!("http_{status}"),
                    )));
                }
                Err(error) => {
                    if error.is_retryable() && attempts < rule.max_attempts {
                        self.record_retry(event, rule, None, attempts, error.code().to_owned());
                        self.backoff(attempts);
                        continue;
                    }
                    return Some(self.report(ReportFields::attempted(
                        event,
                        rule,
                        "refused",
                        attempts,
                        None,
                        error.code(),
                    )));
                }
            }
        }
        None
    }

    /// Record one retry without producing a delivery report.
    fn record_retry(
        &self,
        event: &NotificationEvent,
        rule: &Rule,
        status: Option<u16>,
        attempts: u8,
        reason: String,
    ) {
        self.record(&AuditEntry {
            ts_ms: event.ts_ms,
            event_id: event.id.clone(),
            event: event.kind.as_str().to_owned(),
            rule: rule.id.clone(),
            channel: rule.channel.clone(),
            outcome: "retry".to_owned(),
            status,
            attempts,
            reason,
        });
    }

    fn backoff(&self, attempts: u8) {
        if self.retry_backoff_ms > 0 {
            let wait = self.retry_backoff_ms.saturating_mul(u64::from(attempts));
            std::thread::sleep(std::time::Duration::from_millis(wait));
        }
    }

    fn allow_rate(&self, rule: &Rule, event: &NotificationEvent) -> bool {
        if rule.rate_limit_per_minute == 0 {
            return true;
        }
        let mut rate = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let window = rate.entry(rule.id.clone()).or_default();
        let cutoff = event.ts_ms.saturating_sub(60_000);
        while window.front().is_some_and(|ts| *ts <= cutoff) {
            let _ = window.pop_front();
        }
        let allowed = if window.len() >= rule.rate_limit_per_minute as usize {
            false
        } else {
            window.push_back(event.ts_ms);
            true
        };
        drop(rate);
        allowed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_net::error::NetError;
    use crate::replen_net::headers::Headers;
    use std::collections::HashMap;
    use std::io::Cursor;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::replen_net::transport::{TransportResponse, WireRequest};

    #[derive(Default)]
    struct FakeResolver {
        table: HashMap<String, Vec<SocketAddr>>,
        calls: AtomicU64,
    }

    impl FakeResolver {
        fn public(mut self, host: &str) -> Self {
            self.table.insert(
                host.to_owned(),
                vec![SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                    443,
                )],
            );
            self
        }

        fn calls(&self) -> u64 {
            self.calls.load(Ordering::Relaxed)
        }

        fn loopback(mut self, host: &str) -> Self {
            self.table.insert(
                host.to_owned(),
                vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443)],
            );
            self
        }
    }

    impl Resolver for FakeResolver {
        fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let mut answer = self
                .table
                .get(host)
                .cloned()
                .ok_or_else(|| NetError::DnsFailed {
                    host: host.to_owned(),
                    message: String::from("unknown fake host"),
                })?;
            for address in &mut answer {
                address.set_port(port);
            }
            Ok(answer)
        }
    }

    struct FakeTransport {
        replies: Mutex<VecDeque<u16>>,
        seen: Mutex<Vec<WireRequest>>,
    }

    impl FakeTransport {
        fn new(replies: &[u16]) -> Self {
            Self {
                replies: Mutex::new(VecDeque::from(replies.to_vec())),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> usize {
            self.seen
                .lock()
                .unwrap_or_else(|error| panic!("{error:?}"))
                .len()
        }

        fn seen(&self) -> Vec<WireRequest> {
            self.seen
                .lock()
                .unwrap_or_else(|error| panic!("{error:?}"))
                .clone()
        }
    }

    impl Transport for FakeTransport {
        fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError> {
            self.seen
                .lock()
                .unwrap_or_else(|error| panic!("{error:?}"))
                .push(request.clone());
            let status = self
                .replies
                .lock()
                .unwrap_or_else(|error| panic!("{error:?}"))
                .pop_front()
                .unwrap_or(200);
            Ok(TransportResponse {
                status,
                headers: Headers::new(),
                body: Box::new(Cursor::new(Vec::new())),
            })
        }
    }

    fn temp_state(label: &str) -> PathBuf {
        let path = PathBuf::from("/tmp/opencode").join(format!(
            "replen-notify-{label}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("{error:?}"));
        path
    }

    fn channel(url: &str, kind: ChannelKind) -> ChannelConfig {
        ChannelConfig {
            kind,
            url: url.to_owned(),
            enabled: true,
            credential: None,
            credential_header: None,
            credential_prefix: None,
            timeout_ms: 1_000,
            credential_env: None,
        }
    }

    fn rule(id: &str, channel: &str, events: Vec<EventKind>) -> Rule {
        Rule {
            id: id.to_owned(),
            enabled: true,
            events,
            severity_min: Severity::Info,
            session_filter: None,
            channel: channel.to_owned(),
            template: default_template(),
            redaction: RedactionLevel::Strict,
            rate_limit_per_minute: 5,
            quiet_hours: None,
            max_attempts: 3,
        }
    }

    fn event(ts_ms: i64) -> NotificationEvent {
        NotificationEvent::new(
            EventKind::PermissionAsked,
            Severity::Warn,
            "sess_demo",
            "Deploy review",
            "prompt secret sk-live-canary-0123456789 password=hunter2",
            "http://127.0.0.1:8787/?session=sess_demo",
            ts_ms,
        )
    }

    #[test]
    fn default_settings_are_opt_in_and_validate_closed_schema() {
        let default = NotificationSettings::default();
        assert!(!default.enabled);
        assert_eq!(default.channels.len(), 0);
        assert_eq!(default.rules.len(), 0);
        let encoded = default
            .to_toml()
            .unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(
            NotificationSettings::from_toml(&encoded).unwrap_or_else(|error| panic!("{error:?}")),
            default
        );

        let mut bad_url = default.clone();
        bad_url.channels.insert(
            "hook".to_owned(),
            channel("http://hooks.example.test/x", ChannelKind::Webhook),
        );
        assert!(
            bad_url
                .validate()
                .err()
                .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
                .to_string()
                .contains("https")
        );

        let mut bad_template = default.clone();
        bad_template.channels.insert(
            "hook".to_owned(),
            channel("https://hooks.example.test/x", ChannelKind::Webhook),
        );
        let mut r = rule("r1", "hook", vec![EventKind::TurnDone]);
        r.template = String::from("{secret}");
        bad_template.rules.push(r);
        assert!(
            bad_template
                .validate()
                .err()
                .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
                .to_string()
                .contains("placeholder")
        );

        let mut bad_rule = default.clone();
        bad_rule.channels.insert(
            "hook".to_owned(),
            channel("https://hooks.example.test/x", ChannelKind::Webhook),
        );
        bad_rule
            .rules
            .push(rule("r1", "missing", vec![EventKind::TurnDone]));
        assert!(
            bad_rule
                .validate()
                .err()
                .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
                .to_string()
                .contains("unknown channel")
        );

        let mut version = default;
        version.schema_version = 9;
        assert_eq!(
            version
                .validate()
                .err()
                .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
                .code(),
            "notify.unsupported_version"
        );
    }

    #[test]
    fn redaction_removes_secrets_and_strict_omits_summary() {
        // Rendered by `render_message`; the braces are template placeholders,
        // not `format!` arguments.
        const TEMPLATE: &str = "{event} {session} {summary}";
        let mut strict = rule("strict", "hook", vec![EventKind::PermissionAsked]);
        strict.redaction = RedactionLevel::Strict;
        let rendered = render_message(&strict, &event(1_700_000_000_000));
        assert!(!rendered.contains("canary"), "{rendered}");
        assert!(!rendered.contains("hunter2"), "{rendered}");
        assert!(!rendered.contains("prompt"), "{rendered}");
        assert!(rendered.contains("permission_asked"), "{rendered}");

        let mut summary = strict;
        summary.redaction = RedactionLevel::Summary;
        summary.template = String::from(TEMPLATE);
        let rendered = render_message(&summary, &event(1_700_000_000_000));
        assert!(!rendered.contains("canary"), "{rendered}");
        assert!(!rendered.contains("hunter2"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
    }

    #[test]
    fn webhook_delivery_retries_with_idempotency_credentials_and_audit() {
        let state = temp_state("delivery");
        let secret_value = "top-secret-webhook-credential";
        let mut hook = channel("https://hooks.example.test/replen", ChannelKind::Webhook);
        hook.credential = Some("webhook_token".to_owned());
        let mut r = rule("ops", "hook", vec![EventKind::PermissionAsked]);
        r.max_attempts = 3;
        let settings = NotificationSettings {
            enabled: true,
            channels: BTreeMap::from([("hook".to_owned(), hook)]),
            rules: vec![r],
            ..NotificationSettings::default()
        };
        let transport = Arc::new(FakeTransport::new(&[500, 503, 200]));
        let resolver = Arc::new(FakeResolver::default().public("hooks.example.test"));
        let dispatcher = Dispatcher::new(settings, &state)
            .unwrap_or_else(|error| panic!("{error:?}"))
            .with_transport(transport.clone())
            .with_resolver(resolver)
            .with_retry_backoff_ms(0);
        let resolve = |name: &str, _env: Option<&str>| {
            assert_eq!(name, "webhook_token");
            Ok(Secret::new(secret_value))
        };
        let report = dispatcher.dispatch(&event(1_700_000_000_000), &resolve);
        assert_eq!(report.deliveries.len(), 1);
        let delivery = &report.deliveries[0];
        assert_eq!(delivery.outcome, "delivered");
        assert_eq!(delivery.attempts, 3);
        assert_eq!(delivery.status, Some(200));
        assert_eq!(transport.calls(), 3);
        let seen = transport.seen();
        let first_key = seen[0]
            .headers
            .get("idempotency-key")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .to_owned();
        assert_eq!(
            seen[1]
                .headers
                .get("idempotency-key")
                .unwrap_or_else(|| panic!("called unwrap on None")),
            first_key
        );
        assert_eq!(
            seen[2]
                .headers
                .get("idempotency-key")
                .unwrap_or_else(|| panic!("called unwrap on None")),
            first_key
        );
        assert_eq!(
            seen[0]
                .headers
                .get("authorization")
                .unwrap_or_else(|| panic!("called unwrap on None")),
            format!("Bearer {secret_value}")
        );
        let body = String::from_utf8(
            seen[0]
                .body
                .clone()
                .unwrap_or_else(|| panic!("called unwrap on None")),
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(body.contains("permission_asked"), "{body}");
        assert!(!body.contains("canary"), "{body}");
        assert!(!body.contains(secret_value), "{body}");
        let audit_text =
            std::fs::read_to_string(audit_path(&state)).unwrap_or_else(|error| panic!("{error:?}"));
        assert!(!audit_text.contains(secret_value), "{audit_text}");
        assert!(!audit_text.contains("canary"), "{audit_text}");
        assert!(audit_text.contains("delivered"), "{audit_text}");
        assert!(audit_text.contains("retry"), "{audit_text}");
        let entries = read_audit(&state, 10).unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(entries.len(), 3);
        let _ = std::fs::remove_dir_all(state);
    }
    #[test]
    fn rate_limit_quiet_hours_and_ssrf_are_refused_without_sending() {
        let state = temp_state("guards");
        let mut r = rule(
            "ops",
            "hook",
            vec![EventKind::PermissionAsked, EventKind::Test],
        );
        r.rate_limit_per_minute = 1;
        let settings = NotificationSettings {
            enabled: true,
            channels: BTreeMap::from([(
                "hook".to_owned(),
                channel("https://hooks.example.test/notify", ChannelKind::Slack),
            )]),
            rules: vec![r],
            ..NotificationSettings::default()
        };
        let transport = Arc::new(FakeTransport::new(&[200, 200, 200]));
        let resolver = Arc::new(FakeResolver::default().public("hooks.example.test"));
        let dispatcher = Dispatcher::new(settings.clone(), &state)
            .unwrap_or_else(|error| panic!("{error:?}"))
            .with_transport(transport.clone())
            .with_resolver(resolver.clone())
            .with_retry_backoff_ms(0);
        let resolve = |_name: &str, _env: Option<&str>| Ok(Secret::new("unused"));
        let ts = 1_700_000_000_000;
        let first = dispatcher.dispatch(&event(ts), &resolve);
        assert_eq!(first.deliveries[0].outcome, "delivered");
        let second = dispatcher.dispatch(&event(ts + 1), &resolve);
        assert_eq!(second.deliveries[0].outcome, "rate_limited");
        assert_eq!(transport.calls(), 1);
        let later = dispatcher.dispatch(&event(ts + 61_000), &resolve);
        assert_eq!(later.deliveries[0].outcome, "delivered");
        assert_eq!(transport.calls(), 2);

        let mut quiet = settings;
        quiet.quiet_hours = Some(QuietHours {
            start_hour: 22,
            end_hour: 6,
        });
        let quiet_ts = 22 * 3_600_000 + 123;
        let quiet_report = Dispatcher::new(quiet, &state)
            .unwrap_or_else(|error| panic!("{error:?}"))
            .with_transport(Arc::new(FakeTransport::new(&[200])))
            .with_resolver(Arc::new(
                FakeResolver::default().public("hooks.example.test"),
            ))
            .dispatch(&event(quiet_ts), &resolve);
        assert_eq!(quiet_report.deliveries[0].outcome, "quiet_hours");
        assert_eq!(quiet_report.deliveries[0].attempts, 0);

        let blocked = NotificationSettings {
            enabled: true,
            channels: BTreeMap::from([(
                "hook".to_owned(),
                channel("https://hooks.example.test/notify", ChannelKind::Slack),
            )]),
            rules: vec![rule("ssrf", "hook", vec![EventKind::PermissionAsked])],
            ..NotificationSettings::default()
        };
        let blocked_transport = Arc::new(FakeTransport::new(&[200]));
        let blocked_report = Dispatcher::new(blocked, &state)
            .unwrap_or_else(|error| panic!("{error:?}"))
            .with_transport(blocked_transport.clone())
            .with_resolver(Arc::new(
                FakeResolver::default().loopback("hooks.example.test"),
            ))
            .with_retry_backoff_ms(0)
            .dispatch(&event(ts), &resolve);
        assert_eq!(blocked_report.deliveries[0].outcome, "refused");
        assert_eq!(blocked_report.deliveries[0].reason, "net.blocked");
        assert_eq!(blocked_transport.calls(), 0);
        assert_eq!(resolver.calls(), 2);
        let _ = std::fs::remove_dir_all(state);
    }

    fn assert_channel_payloads(seen: &[WireRequest]) {
        let by_path = |path: &str| {
            seen.iter()
                .find(|req| req.target.to_string().ends_with(path))
                .unwrap_or_else(|| panic!("called unwrap on None"))
        };
        let webhook = String::from_utf8(
            by_path("/webhook")
                .body
                .clone()
                .unwrap_or_else(|| panic!("called unwrap on None")),
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(webhook.contains("\"deep_link\""), "{webhook}");
        assert!(webhook.contains("permission_asked"), "{webhook}");
        let slack = String::from_utf8(
            by_path("/slack")
                .body
                .clone()
                .unwrap_or_else(|| panic!("called unwrap on None")),
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(slack.starts_with("{\"text\":"), "{slack}");
        let teams = String::from_utf8(
            by_path("/teams")
                .body
                .clone()
                .unwrap_or_else(|| panic!("called unwrap on None")),
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(teams.contains("MessageCard"), "{teams}");
        let discord = String::from_utf8(
            by_path("/discord")
                .body
                .clone()
                .unwrap_or_else(|| panic!("called unwrap on None")),
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(discord.starts_with("{\"content\":"), "{discord}");
        let ntfy = by_path("/ntfy");
        assert_eq!(
            ntfy.headers.get("content-type"),
            Some("text/plain; charset=utf-8")
        );
        let ntfy_body = ntfy
            .body
            .as_deref()
            .unwrap_or_else(|| panic!("called unwrap on None"));
        assert_ne!(ntfy_body, b"");
    }

    #[test]
    fn all_channel_payloads_and_atomic_settings_round_trip() {
        let state = temp_state("payloads");
        let channels = [
            ("webhook", ChannelKind::Webhook),
            ("slack", ChannelKind::Slack),
            ("teams", ChannelKind::Teams),
            ("discord", ChannelKind::Discord),
            ("ntfy", ChannelKind::Ntfy),
        ];
        let mut settings = NotificationSettings {
            enabled: true,
            ..NotificationSettings::default()
        };
        for (id, kind) in channels {
            let url = format!("https://hooks.example.test/{id}");
            settings.channels.insert(id.to_owned(), channel(&url, kind));
            settings.rules.push(rule(
                &format!("rule-{id}"),
                id,
                vec![EventKind::PermissionAsked],
            ));
        }
        save_settings(&state, &settings).unwrap_or_else(|error| panic!("{error:?}"));
        let loaded = load_settings(&state).unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(loaded, settings);
        let text = std::fs::read_to_string(settings_path(&state))
            .unwrap_or_else(|error| panic!("{error:?}"));
        assert!(!text.contains("Bearer "), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(settings_path(&state))
                .unwrap_or_else(|error| panic!("{error:?}"))
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let transport = Arc::new(FakeTransport::new(&[200, 200, 200, 200, 200]));
        let dispatcher = Dispatcher::new(loaded, &state)
            .unwrap_or_else(|error| panic!("{error:?}"))
            .with_transport(transport.clone())
            .with_resolver(Arc::new(
                FakeResolver::default().public("hooks.example.test"),
            ))
            .with_retry_backoff_ms(0);
        let resolve = |_name: &str, _env: Option<&str>| Ok(Secret::new("unused"));
        let report = dispatcher.dispatch(&event(1_700_000_000_000), &resolve);
        assert_eq!(report.deliveries.len(), 5);
        assert!(report.deliveries.iter().all(|d| d.outcome == "delivered"));
        let seen = transport.seen();
        assert_eq!(seen.len(), 5);
        assert_channel_payloads(&seen);
        let audit =
            std::fs::read_to_string(audit_path(&state)).unwrap_or_else(|error| panic!("{error:?}"));
        assert!(!audit.contains("canary"), "{audit}");
        let _ = std::fs::remove_dir_all(state);
    }
}
