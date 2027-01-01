//! Per-model facts measured from an endpoint, with provenance.
//!
//! A model's context window, output limit, effort levels and capabilities are
//! facts about the endpoint, not constants in the harness. Every fact records
//! where it came from and how it was established, so an operator can tell a
//! declared number from a probed acceptance and an unknown from a default.

use serde::{Deserialize, Serialize};

use crate::replen_provider::capability::{CacheReporting, Capability, Reasoning, ToolSupport};

use super::metadata::ModelDeclaration;
use super::probe::ProbeReport;

/// Schema version of a stored model profile.
pub const PROFILE_SCHEMA: u32 = 1;
/// Version of the probe suite. A stored probe from another version is stale.
pub const PROBE_VERSION: u32 = 1;

/// Where a fact came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactSource {
    /// Nobody measured it.
    Unknown,
    /// The endpoint's own model metadata declared it.
    Endpoint,
    /// A live probe observed or was refused by the endpoint.
    Probe,
    /// An operator configured it, filling a gap the endpoint did not state.
    Config,
}

impl FactSource {
    /// The word a report prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Endpoint => "endpoint",
            Self::Probe => "probe",
            Self::Config => "config",
        }
    }
}

/// How a fact was established.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    /// No evidence yet.
    Unknown,
    /// The endpoint's metadata stated it.
    Declared,
    /// The endpoint accepted a request carrying the parameter.
    Accepted,
    /// The response actually showed the behaviour.
    Observed,
    /// A bounded probe proved at least this much, not a ceiling.
    LowerBound,
    /// An operator supplied it where the endpoint was silent.
    Override,
}

impl FactKind {
    /// The word a report prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Declared => "declared",
            Self::Accepted => "accepted",
            Self::Observed => "observed",
            Self::LowerBound => "lower_bound",
            Self::Override => "override",
        }
    }
}

/// One fact, its source and the evidence behind it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact<T> {
    /// The value, absent exactly when the source is unknown.
    pub value: Option<T>,
    /// Who supplied it.
    pub source: FactSource,
    /// How it was established.
    pub kind: FactKind,
    /// Unix seconds when it was observed, when it was measured live.
    pub observed_at: Option<u64>,
    /// Probe suite version that produced it, when a probe did.
    pub probe_version: Option<u32>,
    /// Short human-readable evidence: a metadata field or a probe outcome.
    pub evidence: Option<String>,
}

impl<T> Fact<T> {
    /// A fact nobody measured.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            value: None,
            source: FactSource::Unknown,
            kind: FactKind::Unknown,
            observed_at: None,
            probe_version: None,
            evidence: None,
        }
    }

    /// A fact the endpoint's metadata declared.
    pub fn endpoint(value: T, evidence: impl Into<String>, observed_at: u64) -> Self {
        Self {
            value: Some(value),
            source: FactSource::Endpoint,
            kind: FactKind::Declared,
            observed_at: Some(observed_at),
            probe_version: None,
            evidence: Some(evidence.into()),
        }
    }

    /// A fact a live probe established.
    pub fn probe(value: T, kind: FactKind, evidence: impl Into<String>, observed_at: u64) -> Self {
        Self {
            value: Some(value),
            source: FactSource::Probe,
            kind,
            observed_at: Some(observed_at),
            probe_version: Some(PROBE_VERSION),
            evidence: Some(evidence.into()),
        }
    }

    /// A fact an operator supplied where the endpoint was silent.
    pub fn config(value: T) -> Self {
        Self {
            value: Some(value),
            source: FactSource::Config,
            kind: FactKind::Override,
            observed_at: None,
            probe_version: None,
            evidence: Some(String::from("configured")),
        }
    }

    /// Whether the fact is known.
    pub const fn is_known(&self) -> bool {
        self.value.is_some()
    }

    /// The value, when known.
    pub const fn value(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// True when the source is unknown.
    pub const fn source(&self) -> FactSource {
        self.source
    }

    /// The source label.
    pub const fn source_label(&self) -> &'static str {
        self.source.label()
    }

    /// True when the source is unknown.
    pub const fn is_unknown(&self) -> bool {
        matches!(self.source, FactSource::Unknown)
    }

    /// Replace an unknown fact, leaving measured facts alone.
    pub fn fill_if_unknown(&mut self, other: Self) {
        if self.is_unknown() {
            *self = other;
        }
    }

    /// Append probe evidence to an already-known fact without changing its value.
    pub fn note_probe(&mut self, evidence: impl Into<String>, observed_at: u64) {
        let note = evidence.into();
        match &mut self.evidence {
            Some(existing) => {
                existing.push_str("; ");
                existing.push_str(&note);
            }
            None => self.evidence = Some(note),
        }
        if self.observed_at.is_none() {
            self.observed_at = Some(observed_at);
        }
    }
}

/// A disagreement between an endpoint fact and a configured value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict<T> {
    /// The value the endpoint stated or the probe measured.
    pub endpoint: T,
    /// The value an operator configured. It loses; it is reported.
    pub config: T,
}

/// A fact after config fallback and conflict detection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveFact<T> {
    /// The value in force, when any source has one.
    pub value: Option<T>,
    /// The winning source.
    pub source: FactSource,
    /// How the winning value was established.
    pub kind: FactKind,
    /// Evidence for the winning value.
    pub evidence: Option<String>,
    /// A configured value that disagreed with the endpoint.
    pub conflict: Option<Conflict<T>>,
}

impl<T: Clone + PartialEq> Fact<T> {
    /// Resolve this fact against an optional configured value.
    ///
    /// Endpoint and probe facts win. Config fills a gap only when the fact is
    /// unknown. When both are present and differ, the conflict is reported.
    pub fn effective(&self, configured: Option<T>) -> EffectiveFact<T> {
        let conflict = match (&self.value, &configured) {
            (Some(endpoint), Some(config)) if endpoint != config => Some(Conflict {
                endpoint: endpoint.clone(),
                config: config.clone(),
            }),
            _ => None,
        };
        match (&self.value, configured) {
            (Some(value), _) => EffectiveFact {
                value: Some(value.clone()),
                source: self.source,
                kind: self.kind,
                evidence: self.evidence.clone(),
                conflict,
            },
            (None, Some(value)) => EffectiveFact {
                value: Some(value),
                source: FactSource::Config,
                kind: FactKind::Override,
                evidence: Some(String::from("configured")),
                conflict: None,
            },
            (None, None) => EffectiveFact {
                value: None,
                source: FactSource::Unknown,
                kind: FactKind::Unknown,
                evidence: None,
                conflict: None,
            },
        }
    }
}

/// Which wire protocol the model's endpoint speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileProtocol {
    /// Chat completions.
    ChatCompletions,
    /// Responses API.
    Responses,
    /// Anthropic messages.
    Messages,
    /// Gemini native generateContent.
    Gemini,
}

impl ProfileProtocol {
    /// The label stored in the profile.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Gemini => "gemini",
        }
    }
}

impl From<crate::replen_provider::protocol::Protocol> for ProfileProtocol {
    fn from(protocol: crate::replen_provider::protocol::Protocol) -> Self {
        match protocol {
            crate::replen_provider::protocol::Protocol::ChatCompletions => Self::ChatCompletions,
            crate::replen_provider::protocol::Protocol::Responses => Self::Responses,
            crate::replen_provider::protocol::Protocol::Messages => Self::Messages,
            crate::replen_provider::protocol::Protocol::Gemini => Self::Gemini,
        }
    }
}

/// Everything measured about one model, per provider and endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProfile {
    /// Schema version of this stored record.
    pub schema: u32,
    /// When the record was last written, unix seconds.
    pub updated_at: u64,
    /// Provider catalogue name.
    pub provider: String,
    /// Endpoint base URL the facts belong to.
    pub base_url: String,
    /// Model id as the provider spells it.
    pub model: String,
    /// Wire protocol.
    pub protocol: ProfileProtocol,
    /// Adapter package version that wrote the record.
    pub adapter_version: String,
    /// Endpoint-reported revision (for example `created`), when present.
    pub endpoint_revision: Option<String>,
    /// Whether the probe suite ran for this record.
    pub probed: bool,
    /// Probe suite version of the last probe, when it ran.
    pub probe_version: Option<u32>,
    /// Context window in tokens.
    pub context: Fact<u32>,
    /// Maximum output tokens.
    pub max_output: Fact<u32>,
    /// Offered reasoning effort levels.
    pub efforts: Fact<Vec<String>>,
    /// Default reasoning effort, when the endpoint states one.
    pub default_effort: Fact<String>,
    /// Whether the model accepts images.
    pub vision: Fact<bool>,
    /// Whether the endpoint accepts tool definitions.
    pub tools: Fact<bool>,
    /// Whether the endpoint accepts parallel tool calls.
    pub parallel_tools: Fact<bool>,
    /// Whether the endpoint streams answers.
    pub streaming: Fact<bool>,
    /// Whether the endpoint accepts strict tool schemas.
    pub strict_schema: Fact<bool>,
    /// Whether the endpoint accepts JSON-object mode.
    pub json_mode: Fact<bool>,
    /// Whether reasoning output or effort control was observed.
    pub reasoning: Fact<bool>,
    /// How the endpoint reports cache usage.
    pub cache: Fact<CacheReporting>,
    /// Raw pricing object, when the endpoint provides one.
    pub pricing: Fact<serde_json::Value>,
}

impl ModelProfile {
    /// An empty profile with every fact unknown.
    pub fn new(
        provider: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        protocol: crate::replen_provider::protocol::Protocol,
        endpoint_revision: Option<String>,
        now: u64,
    ) -> Self {
        Self {
            schema: PROFILE_SCHEMA,
            updated_at: now,
            provider: provider.into(),
            base_url: base_url.into(),
            model: model.into(),
            protocol: protocol.into(),
            adapter_version: env!("CARGO_PKG_VERSION").to_owned(),
            endpoint_revision,
            probed: false,
            probe_version: None,
            context: Fact::unknown(),
            max_output: Fact::unknown(),
            efforts: Fact::unknown(),
            default_effort: Fact::unknown(),
            vision: Fact::unknown(),
            tools: Fact::unknown(),
            parallel_tools: Fact::unknown(),
            streaming: Fact::unknown(),
            strict_schema: Fact::unknown(),
            json_mode: Fact::unknown(),
            reasoning: Fact::unknown(),
            cache: Fact::unknown(),
            pricing: Fact::unknown(),
        }
    }

    /// Whether this record is for the same provider, endpoint and model.
    #[must_use]
    pub fn same_key(&self, provider: &str, base_url: &str, model: &str) -> bool {
        self.provider == provider && self.base_url == base_url && self.model == model
    }

    /// Whether the stored schema and probe version are usable.
    #[must_use]
    pub const fn is_current(&self) -> bool {
        self.schema == PROFILE_SCHEMA
            && match self.probe_version {
                Some(version) => version <= PROBE_VERSION,
                None => true,
            }
    }

    /// The context window, when known.
    #[must_use]
    pub const fn context_window(&self) -> Option<u32> {
        self.context.value
    }

    /// The offered efforts, empty when unknown.
    #[must_use]
    pub fn efforts_offered(&self) -> &[String] {
        self.efforts.value.as_deref().unwrap_or(&[])
    }

    /// The default effort, when stated.
    #[must_use]
    pub fn default_effort_value(&self) -> Option<&str> {
        self.default_effort.value.as_deref()
    }

    /// Fold the endpoint's declared metadata into this profile.
    ///
    /// Declared facts overwrite unknown ones and refresh a previous endpoint
    /// declaration. Probe facts already present are kept until the next probe
    /// runs, because a live refusal is stronger evidence than a declaration.
    pub fn apply_declaration(&mut self, declaration: &ModelDeclaration, now: u64) {
        self.updated_at = now;
        if let Some(revision) = &declaration.revision {
            self.endpoint_revision = Some(revision.clone());
        }
        if let Some(value) = declaration.context {
            self.context = Fact::endpoint(value, "context_length", now);
        }
        if let Some(value) = declaration.max_output {
            self.max_output = Fact::endpoint(value, "max_output_tokens", now);
        }
        if let Some(value) = &declaration.efforts
            && !matches!(self.efforts.source, FactSource::Probe)
        {
            self.efforts = Fact::endpoint(value.clone(), "reasoning_efforts", now);
        }
        if let Some(value) = &declaration.default_effort {
            self.default_effort = Fact::endpoint(value.clone(), "reasoning_default", now);
        }
        if let Some(value) = declaration.vision {
            self.vision = Fact::endpoint(value, "vision", now);
        }
        if let Some(value) = declaration.tools {
            self.tools = Fact::endpoint(value, "capabilities.tools", now);
        }
        if let Some(value) = declaration.streaming {
            self.streaming = Fact::endpoint(value, "capabilities.streaming", now);
        }
        if let Some(value) = declaration.reasoning
            && self.reasoning.is_unknown()
        {
            self.reasoning = Fact::endpoint(value, "reasoning", now);
        }
        if let Some(value) = &declaration.pricing {
            self.pricing = Fact::endpoint(value.clone(), "pricing", now);
        }
    }

    /// Fold a live probe report into this profile.
    ///
    /// Probe findings replace declarations for capabilities and efforts: a
    /// request the endpoint accepted or refused is more direct evidence than
    /// a listing. Ceilings (context, max output) never come from a probe.
    pub fn apply_probe(&mut self, report: &ProbeReport) {
        self.probed = report.reachable;
        self.probe_version = Some(report.probe_version);
        self.updated_at = report.observed_at;
        if report.reasoning.is_known() {
            self.reasoning = report.reasoning.clone();
        }
        if report.streaming.is_known() {
            self.streaming = report.streaming.clone();
        }
        if report.tools.is_known() {
            self.tools = report.tools.clone();
        }
        if report.parallel_tools.is_known() {
            self.parallel_tools = report.parallel_tools.clone();
        }
        if report.strict_schema.is_known() {
            self.strict_schema = report.strict_schema.clone();
        }
        if report.json_mode.is_known() {
            self.json_mode = report.json_mode.clone();
        }
        if report.vision.is_known() {
            self.vision = report.vision.clone();
        }
        if report.efforts.is_known() {
            self.efforts = report.efforts.clone();
        }
        if report.default_effort.is_known() {
            self.default_effort = report.default_effort.clone();
        }
        if report.cache.is_known() {
            self.cache = report.cache.clone();
        }
    }

    /// The capability record this profile supports, for adapter gating.
    ///
    /// Unknown fields keep the conservative unproven values; measured fields
    /// replace them. This is an answer about the model, not a configuration
    /// default: a context or output ceiling known only here still bounds a
    /// request.
    #[must_use]
    pub fn capability(&self) -> Capability {
        self.capability_over(Capability::unproven())
    }

    /// The capability record with this profile's measured facts over `base`.
    #[must_use]
    pub fn capability_over(&self, base: Capability) -> Capability {
        let tools_enabled = self.tools.value.unwrap_or(base.tools.enabled);
        let reasoning = if self.reasoning.value == Some(true)
            || self
                .efforts
                .value
                .as_ref()
                .is_some_and(|levels| !levels.is_empty())
        {
            Reasoning::Effort
        } else {
            base.reasoning
        };
        Capability {
            tools: ToolSupport {
                enabled: tools_enabled,
                parallel: self.parallel_tools.value.unwrap_or(base.tools.parallel),
                streaming: self.streaming.value.unwrap_or(base.tools.streaming),
            },
            strict_schema: self.strict_schema.value.unwrap_or(base.strict_schema),
            json_mode: self.json_mode.value.unwrap_or(base.json_mode),
            reasoning,
            cache: self.cache.value.unwrap_or(base.cache),
            image_input: self.vision.value.unwrap_or(base.image_input),
            max_output: self.max_output.value.unwrap_or(base.max_output),
        }
    }
}
