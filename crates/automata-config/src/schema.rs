//! The configuration schema: one struct per table the harness reads.
//!
//! There are two families of type here, and the difference is the whole point.
//!
//! - The **layer** types ([`Config`] and its six tables) are what a file may
//!   contain. Every field is optional, because "this layer does not set it" is
//!   a different fact from "this layer sets it to the default", and only the
//!   first lets a lower layer win. They are `deny_unknown_fields`, so a
//!   mistyped key is caught rather than ignored.
//! - The **effective** types ([`Effective`] and its six tables) are the
//!   resolved result. Every field is mandatory, because by then a value has
//!   been chosen and a consumer should not have to ask whether one exists.
//!
//! None of the layer types implement `Default`. The defaults live in
//! `config/defaults.toml`, are parsed into exactly these types, and a field
//! added to a table without a value in that file is a test failure rather than
//! a silent zero. That is what "nothing is hardcoded" costs, and it is cheap.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use automata_core::{Surface, Version};

/// The root: the whole configuration tree, one table per file.
///
/// A workspace keeps `workspace.toml`, `tools.toml`, `permissions.toml`,
/// `git.toml` and `providers.toml` side by side, and this type is the union.
/// `<marker>/coverage.toml` is not one of them: it is the coverage policy, owned by
/// `automata-coverage`, and [`crate::FOREIGN`] makes this resolver skip it. A layer
/// document holds any subset of the tables; a table it omits is an absence,
/// not an empty value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The schema version the document was written against.
    ///
    /// Absent in a layer that does not restate it; always present in the
    /// effective configuration, because the built-in defaults carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,
    /// The generated-config schema version (canonical two-file config).
    ///
    /// Distinct from the historical `version` protocol/schema line: this
    /// numbers the config file format and is migrated by the bootstrap
    /// module. A layer may omit it; generated files always carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    /// Workspace identity, directories and hosted projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Workspace>,
    /// Tool backends and their limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Tools>,
    /// Coverage policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    /// The permission default and its rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    /// Git lane and commit policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<Git>,
    /// Providers and their limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Providers>,
    /// Model routing: the approved order, the roles and the catalogue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
    /// The browser target's network grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<Browser>,
    /// The outbound HTTP capability's network grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkGrant>,
    /// Extension enablement and surface narrowing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Extensions>,
    /// REPL-MCP server declarations folded into the canonical config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Mcp>,
    /// Organization-managed policy controls (managed policy layer only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<Managed>,
}

/// The organization-managed policy table.
///
/// This table is accepted only from the managed policy source; a user,
/// workspace, project or session layer that writes it is refused by name.
/// Absent lists mean no restriction; a present empty list allows nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Managed {
    /// Provider names allowed to run. Absent means every admitted provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_providers: Option<Vec<String>>,
    /// Model ids allowed to run. Absent means every admitted model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_models: Option<Vec<String>>,
    /// Tool/backend names allowed. Absent means every configured tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
    /// Plugin names allowed to load and run. Absent means every plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_plugins: Option<Vec<String>>,
    /// MCP server names allowed to mount. Absent means every declared server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_mcp_servers: Option<Vec<String>>,
    /// Interceptor ids or interception points blocked from running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_interceptors: Option<Vec<String>>,
    /// Whether operator auto-answer (bypass) mode may be enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_bypass: Option<bool>,
    /// Whether source plugins may build automatically when no prebuilt exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_auto_build: Option<bool>,
    /// Whether a sandboxed launcher is required for runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_sandbox: Option<bool>,
    /// Whether kernel audit logging is required for runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_audit: Option<bool>,
    /// Whether opt-in telemetry export is allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_telemetry: Option<bool>,
}

/// The `[mcp]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mcp {
    /// External MCP servers, by name. Validated by `automata-repl-mcp`; this
    /// layer carries the shape in the canonical config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servers: Option<BTreeMap<String, McpServer>>,
}

/// One folded MCP server declaration. Field rules and validation live in
/// `automata-repl-mcp`; credentials are broker references only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    /// `stdio` or `http`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// STDIO program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// STDIO arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// HTTP endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Environment variable names (never values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<String>>,
    /// Broker credential reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Optional tool allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
}

/// The `[extensions]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extensions {
    /// REPL-Tool settings by folder/package name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<BTreeMap<String, ExtensionSettings>>,
    /// Go plugin settings by plugin name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<BTreeMap<String, ExtensionSettings>>,
}

/// Per-extension overrides.
///
/// Configuration may disable an extension or narrow its applicable surfaces.
/// It can never add a surface the manifest did not declare: narrowing is
/// intersected with `plugin.toml`'s `targets` by the plugin host, and surface
/// applicability is not a permission grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionSettings {
    /// Whether the extension is enabled (defaults to true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Optional strict subset of the extension's declared targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<Surface>>,
    /// Build policy for a source-distributed plugin: `auto`, `always` or
    /// `never`. Ignored for non-plugin extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<PluginBuildPolicy>,
}

/// How a source-distributed plugin is compiled when no verified prebuilt entry
/// is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginBuildPolicy {
    /// Use a verified prebuilt executable when present, otherwise build.
    #[default]
    Auto,
    /// Always compile from source into the ignored cache.
    Always,
    /// Never compile; require a verified prebuilt executable.
    Never,
}

/// The `[network]` table.
///
/// The hosts an `ai.http` capability request may reach. An entry is a host
/// authority optionally carrying a scheme and a path prefix:
/// `example.test`, `127.0.0.1:8080`, `https://example.test/api` or
/// `http://127.0.0.1:8080/data`. Empty means the HTTP client reaches nothing,
/// which is the default. The `net.http` permission rule still decides whether
/// a request is allowed, asked or denied; this list is the client's own
/// allowlist and address policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkGrant {
    /// The hosts the HTTP capability may reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
}

/// The `[workspace]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    /// The workspace name, used in logs and in the event log's provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Where derived state lives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<String>,
    /// Where derived caches live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
    /// The projects this workspace hosts. Empty means the workspace is the
    /// project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<String>>,
}

/// The `[browser]` table.
///
/// A browser target reaches the network only through this grant. `net_allow`
/// is the allowlist `browser.net` checks: an authority such as
/// `127.0.0.1:8080`, `localhost` or `https://example.test`. Empty means the
/// browser reaches nothing, which is the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    /// The hosts a browser target may reach, as authorities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_allow: Option<Vec<String>>,
}

/// The `[tools]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    /// A tool call that outlives this is cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_timeout_ms: Option<u64>,
    /// The largest tool result accepted without truncation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<u64>,
    /// The backend for each tool, by tool name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backends: Option<BTreeMap<String, Backend>>,
}

/// A tool backend, named by string.
///
/// This is deliberately open. The set of backends is the tool registry's
/// catalogue (`crates/automata-tools`), and it grows with every capability. A closed
/// enum here would mean the schema layer enumerating names it does not own, and
/// every new backend would be a config schema change. It also produced a
/// contradiction: the `[tools.backends]` comment in `defaults.toml` says
/// "shell", "native" or a crate name, while the type accepted exactly two of
/// those, so a valid file was refused by `automata config check`.
///
/// The split is: this layer validates the *shape* of the name, and the registry
/// validates that the name *exists*, reporting its alternatives and fallback
/// when it does not. Two layers, two questions, no duplication.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Backend(String);

impl Backend {
    /// A backend name that is well formed.
    ///
    /// # Errors
    ///
    /// Returns the reason the name is unusable: empty, non-ASCII, or carrying
    /// whitespace or control characters. A name that is well formed but unknown
    /// is not this type's business; the registry refuses it with the
    /// alternatives.
    pub fn new(name: impl Into<String>) -> Result<Self, BackendNameError> {
        let name = name.into();
        if name.is_empty() {
            return Err(BackendNameError::Empty);
        }
        if !name.is_ascii() {
            return Err(BackendNameError::NotAscii);
        }
        if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(BackendNameError::Whitespace);
        }
        Ok(Self(name))
    }

    /// The name, as written in configuration.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Backend {
    type Error = BackendNameError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<Backend> for String {
    fn from(backend: Backend) -> Self {
        backend.0
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a backend name is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendNameError {
    /// The name is empty.
    Empty,
    /// The name contains a character outside ASCII.
    NotAscii,
    /// The name contains whitespace or a control character.
    Whitespace,
}

impl std::fmt::Display for BackendNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("a backend name cannot be empty"),
            Self::NotAscii => f.write_str("a backend name must be ASCII"),
            Self::Whitespace => {
                f.write_str("a backend name cannot contain whitespace or control characters")
            }
        }
    }
}

impl std::error::Error for BackendNameError {}

/// The `[coverage]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    /// Whether coverage is computed at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Whether a change needs evidence before it may close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_evidence: Option<bool>,
    /// The floor a covered area must clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_percent: Option<u8>,
}

/// The `[permissions]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// The decision for an action no rule matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PermissionMode>,
    /// Rules that allow an action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// Rules that ask the operator before an action proceeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Vec<String>>,
    /// Rules that refuse an action. Deny wins over allow, always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
}

/// The default permission decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionMode {
    /// Proceed without asking.
    Allow,
    /// Ask the operator.
    Ask,
    /// Refuse.
    Deny,
}

/// The `[git]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Git {
    /// How a lane integrates with its base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<History>,
    /// The branch prefix a lane gets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane_prefix: Option<String>,
    /// The subject limit the commit-message check enforces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_subject_limit: Option<u16>,
    /// The body width the commit-message check enforces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_body_width: Option<u16>,
}

/// How a lane integrates with its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum History {
    /// Keep the lane's commits and add a merge commit.
    Merge,
    /// Replay the lane's commits onto the base.
    Rebase,
    /// Collapse the lane into one commit on the base.
    Squash,
}

/// The `[providers]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Providers {
    /// A provider request that outlives this is retried, then refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// How many times a failed request is retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u8>,
    /// Whether a client this configuration builds may open a socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    /// The provider catalogue, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<BTreeMap<String, ProviderEntry>>,
}

/// Whether a live provider request may open a socket.
///
/// This is the mode `automata-net`'s client takes: `off` means no name is resolved,
/// no socket is opened and no request is built, while `on` still holds the
/// client to its `Policy` and `IpPolicy`. The two answer different questions,
/// and only the second used to be configurable.
///
/// `proxy` is deliberately absent. A proxy is an endpoint, and naming one is a
/// setting the sandbox's mode vocabulary owns; this table answers the one
/// binary question a run asks before it builds a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Requests are sent, under the client's target and address policy.
    On,
    /// No request is sent; a live provider is refused by name.
    Off,
}

/// One provider in the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    /// The adapter kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProviderKind>,
    /// The base URL, when the adapter takes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The model a request uses when it names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The broker reference or environment variable name holding this
    /// provider's credential. Never the credential value itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// The environment variable declared for this provider's credential.
    /// Resolution checks the OS keyring, the credentials file, then exactly
    /// this variable; it is never derived from the provider name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// Optional enterprise gateway profile (Azure, Vertex, Bedrock or custom).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<GatewayProfile>,
    /// Optional header name carrying the resolved credential instead of the
    /// adapter default (for example `api-key` for Azure `OpenAI`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<String>,
    /// Optional authorization scheme inserted before the credential value
    /// (for example `Bearer` for Vertex/Bedrock gateway tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_scheme: Option<String>,
}

/// Named enterprise gateway profiles that adjust endpoint/auth defaults
/// without embedding credentials in configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayProfile {
    /// Azure `OpenAI` / enterprise OpenAI-compatible deployment.
    Azure,
    /// Vertex AI OpenAI/Gemini-compatible endpoint with OAuth bearer token.
    Vertex,
    /// Bedrock gateway endpoint using an exchanged bearer token.
    Bedrock,
    /// Custom enterprise gateway described by `base_url`/`auth_header` fields.
    Custom,
}

/// A provider adapter kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// The `[OI]` chat-completions shape.
    Openai,
    /// The Anthropic messages shape.
    Anthropic,
    /// The Gemini native generateContent shape.
    Gemini,
    /// A server on this machine.
    Local,
    /// A recorded double, for the integration gate.
    Mock,
}

/// The `[routing]` table.
///
/// `SPEC.md` section 5 puts "models, routing" in the config layer, and section
/// 6 makes a credit the same unit as an item's size weight, so routing's
/// criteria and the board's sizes speak one number. This table is where the
/// approved order and the model catalogue live; the *meaning* of an entry is
/// `automata-routing`'s to check, on the same split [`Backend`] documents: this layer
/// validates the shape, and the crate that owns the vocabulary validates that
/// the name exists and reports its alternatives when it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routing {
    /// The approved providers, most preferred first.
    ///
    /// This list *is* the order a request falls back in: a role's list selects
    /// which models that role may use, and the approved list decides which of
    /// them is tried first. A provider absent from this list is never called,
    /// whatever a role says - which is how "synthetic first, refuseless second,
    /// nothing else" is expressed as data rather than as a comparison in a
    /// function.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Vec<String>>,
    /// The models each role may use, by role name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<BTreeMap<String, Vec<String>>>,
    /// The model catalogue, by the name a role refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<BTreeMap<String, ModelRoute>>,
}

/// One model in the routing catalogue.
///
/// Every field is optional in the layer, and `automata-routing` refuses an entry
/// that leaves one out with a typed error naming the model and the key: a
/// missing context length that defaulted to zero would silently reject every
/// request, which is the class of defect the "no default in Rust" rule exists
/// to prevent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRoute {
    /// The provider this model is reached through, as `[providers.catalog]`
    /// names it. This is what the approved list is checked against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The model id as the provider spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How many tokens of context the model accepts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    /// The cost tier, which is a policy label and not a measured price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostTier>,
    /// The languages the model is trusted with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    /// Whether the model accepts images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    /// The largest item weight this model is trusted with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u8>,
    /// What the model bills, when the operator records a price.
    ///
    /// This is the billing fact beside the capabilities, not a policy label:
    /// [`ModelRoute::cost`] is a tier an operator assigns, and this is the four
    /// rates the ledger prices a turn with. A model with no price record is
    /// billed as `unknown`; it is never guessed from a tier.
    ///
    /// The built-in default ships an empty catalogue (`config/defaults.toml`
    /// names no model), so a fresh workspace reports `unknown` until an
    /// operator records a price in a layer - which is the honest state, since
    /// this tree has no rate it can vouch for. A deployment that prices its
    /// models records them in the workspace layer, and `config explain` names
    /// that layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
    /// The effort levels this model is offered at, as the operator spells
    /// them: an open list such as `["low", "high", "max"]`, not a closed
    /// enumeration, because the catalogue is the source for which levels a
    /// model offers. This layer does not spell-check a level against any
    /// provider's vocabulary; that refusal belongs to the slice that knows
    /// the wire vocabulary.
    ///
    /// Absent means none offered, and resolves exactly as every entry
    /// written before this member existed did. A present list is validated
    /// at resolution (see `crate::resolve`): an empty list, a blank entry
    /// and a duplicate entry are refused naming the model, because each of
    /// those is an accident masquerading as a declaration - and the
    /// explicit spelling of "offers none" is the absent member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
}

/// A model's price record: four rates per million tokens, in millionths of USD.
///
/// Every field is required inside a present record. A price with three of four
/// rates cannot bill a turn that used the fourth class, so a partial record is
/// refused at parse time rather than silently leaving a class unpriced. A class
/// a provider does not charge for is written `0`.
///
/// The unit is US dollars and there is no other: `automata-budget` has no currency
/// conversion and the report states the currency once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPrice {
    /// Millionths of USD per million fresh prompt tokens.
    pub input: u64,
    /// Millionths of USD per million prompt tokens served from a cache.
    pub cache_read: u64,
    /// Millionths of USD per million prompt tokens written to a cache.
    pub cache_write: u64,
    /// Millionths of USD per million output tokens, reasoning included.
    pub output: u64,
}

/// A cost tier, ordered from cheapest to dearest.
///
/// A ceiling is a comparison, so the order is the type's: `Low < Standard <
/// High`. The tier is a label an operator assigns, never a price this harness
/// computes, because a price it computed would be a price it had to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CostTier {
    /// The cheapest tier a catalogue may declare.
    Low,
    /// The ordinary tier.
    Standard,
    /// The dearest tier, for work that is worth it.
    High,
}

impl CostTier {
    /// The word configuration and a report agree on.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Standard => "standard",
            Self::High => "high",
        }
    }
}

impl std::fmt::Display for CostTier {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// The effective configuration: every table present, every field set.
///
/// [`Config`] is a layer and may omit anything; this is the resolved result and
/// may omit nothing. Consumers take `&Effective`, so "is `git` configured?" is
/// not a question a caller ever has to ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// The schema version in force.
    pub version: Version,
    /// The generated-config schema version in force.
    pub schema_version: u32,
    /// Workspace identity and directories.
    pub workspace: EffectiveWorkspace,
    /// Tool backends and limits.
    pub tools: EffectiveTools,
    /// Coverage policy.
    pub coverage: EffectiveCoverage,
    /// Permission default and rules.
    pub permissions: EffectivePermissions,
    /// Git lane and commit policy.
    pub git: EffectiveGit,
    /// Providers and their limits.
    pub providers: EffectiveProviders,
    /// Model routing: the approved order, the roles and the catalogue.
    pub routing: EffectiveRouting,
    /// The browser target's network grant.
    pub browser: EffectiveBrowser,
    /// The outbound HTTP capability's network grant.
    pub network: EffectiveNetworkGrant,
    /// Extension enablement and surface narrowing.
    pub extensions: EffectiveExtensions,
    /// Organization-managed policy controls.
    pub managed: EffectiveManaged,
}

/// The resolved managed policy controls.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct EffectiveManaged {
    /// Provider allowlist; None means open.
    pub allowed_providers: Option<Vec<String>>,
    /// Model allowlist; None means open.
    pub allowed_models: Option<Vec<String>>,
    /// Tool/backend allowlist; None means open.
    pub allowed_tools: Option<Vec<String>>,
    /// Plugin allowlist; None means open.
    pub allowed_plugins: Option<Vec<String>>,
    /// MCP server allowlist; None means open.
    pub allowed_mcp_servers: Option<Vec<String>>,
    /// Blocked interceptor ids or points.
    pub blocked_interceptors: Vec<String>,
    /// Whether operator auto-answer mode may be enabled.
    pub allow_bypass: bool,
    /// Whether source plugins may auto-build.
    pub allow_auto_build: bool,
    /// Whether a sandboxed launcher is required.
    pub require_sandbox: bool,
    /// Whether kernel audit logging is required.
    pub require_audit: bool,
    /// Whether opt-in telemetry is allowed.
    pub allow_telemetry: bool,
}

impl EffectiveManaged {
    fn named(list: Option<&[String]>, name: &str) -> bool {
        list.is_none_or(|items| items.iter().any(|item| item == "*" || item == name))
    }

    /// Whether the provider name is allowed by managed policy.
    #[must_use]
    pub fn allows_provider(&self, name: &str) -> bool {
        Self::named(self.allowed_providers.as_deref(), name)
    }

    /// Whether the model id is allowed by managed policy.
    #[must_use]
    pub fn allows_model(&self, model: &str) -> bool {
        Self::named(self.allowed_models.as_deref(), model)
    }

    /// Whether the tool/backend name is allowed by managed policy.
    #[must_use]
    pub fn allows_tool(&self, tool: &str) -> bool {
        Self::named(self.allowed_tools.as_deref(), tool)
    }

    /// Whether the plugin name is allowed by managed policy.
    #[must_use]
    pub fn allows_plugin(&self, plugin: &str) -> bool {
        Self::named(self.allowed_plugins.as_deref(), plugin)
    }

    /// Whether the MCP server name is allowed by managed policy.
    #[must_use]
    pub fn allows_mcp_server(&self, server: &str) -> bool {
        Self::named(self.allowed_mcp_servers.as_deref(), server)
    }

    /// Whether an interceptor id or point is blocked by managed policy.
    #[must_use]
    pub fn blocks_interceptor(&self, id: &str, point: &str) -> bool {
        self.blocked_interceptors
            .iter()
            .any(|entry| entry == "*" || entry == id || entry == point)
    }
}

/// The resolved `[extensions]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveExtensions {
    /// Tools by package name.
    pub tools: BTreeMap<String, EffectiveExtensionSettings>,
    /// Plugins by plugin name.
    pub plugins: BTreeMap<String, EffectiveExtensionSettings>,
}

/// One resolved extension override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveExtensionSettings {
    /// Whether the extension is enabled.
    pub enabled: bool,
    /// Narrowed surface set; `None` means no narrowing.
    pub targets: Option<Vec<Surface>>,
    /// Build policy for a source-distributed plugin.
    pub build: PluginBuildPolicy,
}

/// The resolved `[workspace]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveWorkspace {
    /// The workspace name.
    pub name: String,
    /// Where derived state lives.
    pub state_dir: String,
    /// Where derived caches live.
    pub cache_dir: String,
    /// The projects this workspace hosts.
    pub projects: Vec<String>,
}

/// The resolved `[tools]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveTools {
    /// A tool call that outlives this is cancelled.
    pub default_timeout_ms: u64,
    /// The largest tool result accepted without truncation.
    pub max_output_bytes: u64,
    /// The backend for each tool.
    pub backends: BTreeMap<String, Backend>,
}

/// The resolved `[browser]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveBrowser {
    /// The hosts a browser target may reach.
    pub net_allow: Vec<String>,
}

/// The resolved `[network]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveNetworkGrant {
    /// The hosts the HTTP capability may reach.
    pub allow: Vec<String>,
}

/// The resolved `[coverage]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveCoverage {
    /// Whether coverage is computed at all.
    pub enabled: bool,
    /// Whether a change needs evidence before it may close.
    pub require_evidence: bool,
    /// The floor a covered area must clear.
    pub minimum_percent: u8,
}

/// The resolved `[permissions]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePermissions {
    /// The decision for an action no rule matches.
    pub mode: PermissionMode,
    /// Rules that allow an action.
    pub allow: Vec<String>,
    /// Rules that ask the operator before an action proceeds.
    pub ask: Vec<String>,
    /// Rules that refuse an action.
    pub deny: Vec<String>,
}

/// The resolved `[git]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveGit {
    /// How a lane integrates with its base.
    pub history: History,
    /// The branch prefix a lane gets.
    pub lane_prefix: String,
    /// The subject limit the commit-message check enforces.
    pub commit_subject_limit: u16,
    /// The body width the commit-message check enforces.
    pub commit_body_width: u16,
}

/// The resolved `[providers]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveProviders {
    /// A provider request that outlives this is retried, then refused.
    pub timeout_ms: u64,
    /// How many times a failed request is retried.
    pub max_retries: u8,
    /// Whether a live provider client may open a socket.
    pub network: Network,
    /// The provider catalogue, by name.
    pub catalog: BTreeMap<String, ProviderEntry>,
}

/// The resolved `[routing]` table.
///
/// The three fields are mandatory, so a consumer never asks whether routing is
/// configured. The catalogue's entries keep their optional fields on purpose:
/// "the entry names no context length" is a fact `automata-routing` refuses with a
/// sentence naming the model and the key, and turning it into a zero here would
/// be the silent default this crate exists to avoid. This layer answers "is the
/// shape well formed"; `automata-routing` answers "is the catalogue usable".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRouting {
    /// The approved providers, most preferred first.
    pub approved: Vec<String>,
    /// The models each role may use, by role name.
    pub roles: BTreeMap<String, Vec<String>>,
    /// The model catalogue, by the name a role refers to.
    pub models: BTreeMap<String, ModelRoute>,
}

fn resolve_extensions(
    settings: BTreeMap<String, ExtensionSettings>,
) -> BTreeMap<String, EffectiveExtensionSettings> {
    settings
        .into_iter()
        .map(|(name, entry)| {
            (
                name,
                EffectiveExtensionSettings {
                    enabled: entry.enabled.unwrap_or(true),
                    targets: entry.targets,
                    build: entry.build.unwrap_or_default(),
                },
            )
        })
        .collect()
}

impl Effective {
    /// Promote a fully-populated layer to the effective configuration.
    ///
    /// The only way this fails is a built-in default that is missing a table or
    /// a field, which is a defect in `config/defaults.toml` reported as
    /// [`MissingDefault`] rather than panicked over.
    ///
    /// # Errors
    ///
    /// [`MissingDefault`] naming the table or field the built-in defaults did
    /// not set.
    #[allow(clippy::too_many_lines)]
    pub fn from_config(config: Config) -> Result<Self, MissingDefault> {
        let workspace = config.workspace.ok_or(MissingDefault("workspace"))?;
        let tools = config.tools.ok_or(MissingDefault("tools"))?;
        let coverage = config.coverage.ok_or(MissingDefault("coverage"))?;
        let permissions = config.permissions.ok_or(MissingDefault("permissions"))?;
        let git = config.git.ok_or(MissingDefault("git"))?;
        let providers = config.providers.ok_or(MissingDefault("providers"))?;
        let routing = config.routing.ok_or(MissingDefault("routing"))?;
        let browser = config.browser.ok_or(MissingDefault("browser"))?;
        let network = config.network.ok_or(MissingDefault("network"))?;
        let extensions = config.extensions.ok_or(MissingDefault("extensions"))?;
        let plugin_settings = extensions
            .plugins
            .ok_or(MissingDefault("extensions.plugins"))?;
        let tool_settings = extensions.tools.ok_or(MissingDefault("extensions.tools"))?;
        let managed = config.managed.ok_or(MissingDefault("managed"))?;

        Ok(Self {
            version: config.version.ok_or(MissingDefault("version"))?,
            schema_version: config
                .schema_version
                .ok_or(MissingDefault("schema_version"))?,
            workspace: EffectiveWorkspace {
                name: workspace.name.ok_or(MissingDefault("workspace.name"))?,
                state_dir: workspace
                    .state_dir
                    .ok_or(MissingDefault("workspace.state_dir"))?,
                cache_dir: workspace
                    .cache_dir
                    .ok_or(MissingDefault("workspace.cache_dir"))?,
                projects: workspace
                    .projects
                    .ok_or(MissingDefault("workspace.projects"))?,
            },
            tools: EffectiveTools {
                default_timeout_ms: tools
                    .default_timeout_ms
                    .ok_or(MissingDefault("tools.default_timeout_ms"))?,
                max_output_bytes: tools
                    .max_output_bytes
                    .ok_or(MissingDefault("tools.max_output_bytes"))?,
                backends: tools.backends.ok_or(MissingDefault("tools.backends"))?,
            },
            coverage: EffectiveCoverage {
                enabled: coverage.enabled.ok_or(MissingDefault("coverage.enabled"))?,
                require_evidence: coverage
                    .require_evidence
                    .ok_or(MissingDefault("coverage.require_evidence"))?,
                minimum_percent: coverage
                    .minimum_percent
                    .ok_or(MissingDefault("coverage.minimum_percent"))?,
            },
            permissions: EffectivePermissions {
                mode: permissions.mode.ok_or(MissingDefault("permissions.mode"))?,
                allow: permissions
                    .allow
                    .ok_or(MissingDefault("permissions.allow"))?,
                ask: permissions.ask.ok_or(MissingDefault("permissions.ask"))?,
                deny: permissions.deny.ok_or(MissingDefault("permissions.deny"))?,
            },
            git: EffectiveGit {
                history: git.history.ok_or(MissingDefault("git.history"))?,
                lane_prefix: git.lane_prefix.ok_or(MissingDefault("git.lane_prefix"))?,
                commit_subject_limit: git
                    .commit_subject_limit
                    .ok_or(MissingDefault("git.commit_subject_limit"))?,
                commit_body_width: git
                    .commit_body_width
                    .ok_or(MissingDefault("git.commit_body_width"))?,
            },
            providers: EffectiveProviders {
                timeout_ms: providers
                    .timeout_ms
                    .ok_or(MissingDefault("providers.timeout_ms"))?,
                max_retries: providers
                    .max_retries
                    .ok_or(MissingDefault("providers.max_retries"))?,
                network: providers
                    .network
                    .ok_or(MissingDefault("providers.network"))?,
                catalog: providers
                    .catalog
                    .ok_or(MissingDefault("providers.catalog"))?,
            },
            routing: EffectiveRouting {
                approved: routing.approved.ok_or(MissingDefault("routing.approved"))?,
                roles: routing.roles.ok_or(MissingDefault("routing.roles"))?,
                models: routing.models.ok_or(MissingDefault("routing.models"))?,
            },
            browser: EffectiveBrowser {
                net_allow: browser
                    .net_allow
                    .ok_or(MissingDefault("browser.net_allow"))?,
            },
            network: EffectiveNetworkGrant {
                allow: network.allow.ok_or(MissingDefault("network.allow"))?,
            },
            extensions: EffectiveExtensions {
                tools: resolve_extensions(tool_settings),
                plugins: resolve_extensions(plugin_settings),
            },
            managed: EffectiveManaged {
                allowed_providers: managed.allowed_providers,
                allowed_models: managed.allowed_models,
                allowed_tools: managed.allowed_tools,
                allowed_plugins: managed.allowed_plugins,
                allowed_mcp_servers: managed.allowed_mcp_servers,
                blocked_interceptors: managed.blocked_interceptors.unwrap_or_default(),
                allow_bypass: managed
                    .allow_bypass
                    .ok_or(MissingDefault("managed.allow_bypass"))?,
                allow_auto_build: managed
                    .allow_auto_build
                    .ok_or(MissingDefault("managed.allow_auto_build"))?,
                require_sandbox: managed
                    .require_sandbox
                    .ok_or(MissingDefault("managed.require_sandbox"))?,
                require_audit: managed
                    .require_audit
                    .ok_or(MissingDefault("managed.require_audit"))?,
                allow_telemetry: managed
                    .allow_telemetry
                    .ok_or(MissingDefault("managed.allow_telemetry"))?,
            },
        })
    }
}

/// A value the built-in defaults failed to provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingDefault(
    /// The dotted key that is absent.
    pub &'static str,
);

impl std::fmt::Display for MissingDefault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the built-in defaults have no value for `{}`, so no layer can be resolved",
            self.0
        )
    }
}

impl std::error::Error for MissingDefault {}

#[cfg(test)]
mod permissions_tests {
    use super::Config;
    use crate::schema::PermissionMode;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn folded_mcp_servers_parse_in_config() -> TestResult {
        let parsed: Config = toml::from_str(
            r#"schema_version = 1

[mcp.servers.notes]
transport = "stdio"
command = "notes"
env = ["HOME"]
"#,
        )?;
        let mcp = parsed.mcp.ok_or("mcp table missing")?;
        let server = mcp
            .servers
            .as_ref()
            .and_then(|servers| servers.get("notes"))
            .ok_or("notes server missing")?;
        assert_eq!(server.command.as_deref(), Some("notes"));
        assert!(
            toml::from_str::<Config>(
                r#"[mcp.servers.notes]
transport = "stdio"
unknown = true
"#
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn the_permissions_table_parses_mode_allow_and_deny() -> TestResult {
        // The three keys the broker consumes, parsed as data. The grammar of a
        // rule belongs to `automata-permissions`; this layer owns the table's shape,
        // and a value it cannot read is refused here.
        let parsed: Config = toml::from_str(
            "[permissions]\n\
             mode = \"deny\"\n\
             allow = [\"fs.read:src/**\"]\n\
             deny = [\"fs.write:.git/**\"]\n",
        )?;
        let permissions = parsed.permissions.ok_or("the table is present")?;
        assert_eq!(permissions.mode, Some(PermissionMode::Deny));
        assert_eq!(permissions.allow, Some(vec!["fs.read:src/**".to_owned()]));
        assert_eq!(permissions.deny, Some(vec!["fs.write:.git/**".to_owned()]));
        Ok(())
    }

    #[test]
    fn a_permissions_mode_outside_the_three_is_refused() {
        let parsed: Result<Config, _> = toml::from_str("[permissions]\nmode = \"maybe\"\n");
        assert!(parsed.is_err(), "`maybe` is not one of allow, ask and deny");
    }

    #[test]
    fn extensions_parse_tools_and_plugins() -> TestResult {
        let parsed: Config = toml::from_str(
            "[extensions.plugins.goal]\nenabled = false\ntargets = [\"tui\", \"web\"]\n",
        )?;
        let plugins = parsed
            .extensions
            .and_then(|e| e.plugins)
            .ok_or("plugins table")?;
        let goal = plugins.get("goal").ok_or("goal settings")?;
        assert_eq!(goal.enabled, Some(false));
        assert_eq!(
            goal.targets,
            Some(vec![
                automata_core::Surface::Tui,
                automata_core::Surface::Web
            ])
        );
        let bad: Result<Config, _> =
            toml::from_str("[extensions.plugins.goal]\ntargets = [\"cli\"]\n");
        assert!(bad.is_err());
        Ok(())
    }

    #[test]
    fn a_permissions_key_outside_the_table_is_refused() {
        // `ask` is a decision, not a key. A table the schema does not know is
        // refused rather than ignored: a misspelt permission is a permission
        // that would not set.
        let parsed: Result<Config, _> = toml::from_str("[permissions]\nask = true\n");
        assert!(parsed.is_err());
    }
}

#[cfg(test)]
mod effective_tests {
    use super::{Config, Effective, MissingDefault};

    #[test]
    fn a_layer_missing_a_table_is_a_missing_default() {
        let config = Config {
            version: Some(automata_core::SCHEMA),
            schema_version: Some(1),
            workspace: None,
            tools: None,
            coverage: None,
            permissions: None,
            git: None,
            providers: None,
            routing: None,
            browser: None,
            network: None,
            extensions: None,
            mcp: None,
            managed: None,
        };
        let Err(error) = Effective::from_config(config) else {
            panic!("a missing table must be a MissingDefault");
        };
        assert_eq!(error, MissingDefault("workspace"));
    }
}

#[cfg(test)]
mod backend_name_tests {
    use super::{Backend, BackendNameError};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn any_well_formed_name_is_a_backend() -> TestResult {
        // The registry's catalogue decides which names exist. This layer only
        // refuses a name that cannot be a name.
        for name in [
            "shell",
            "native",
            "ripgrep",
            "ugrep",
            "ast-grep",
            "imara-diff",
        ] {
            let backend = Backend::new(name)?;
            assert_eq!(backend.as_str(), name);
            assert_eq!(backend.to_string(), name);
        }
        Ok(())
    }

    #[test]
    fn a_name_that_cannot_be_a_name_is_refused() {
        assert_eq!(Backend::new(""), Err(BackendNameError::Empty));
        assert_eq!(
            Backend::new("ripgre\u{70}\u{e9}"),
            Err(BackendNameError::NotAscii)
        );
        assert_eq!(Backend::new("rip grep"), Err(BackendNameError::Whitespace));
        assert_eq!(Backend::new("rip\tgrep"), Err(BackendNameError::Whitespace));
    }

    #[test]
    fn a_crate_name_round_trips_through_toml() -> TestResult {
        // The regression this replaces: `[tools.backends]` documented "shell",
        // "native" or a crate name, while the type accepted exactly two of
        // those, so a valid file was refused by `automata config check`.
        #[derive(serde::Deserialize)]
        struct Table {
            backend: Backend,
        }
        let parsed: Table = toml::from_str(r#"backend = "ast-grep""#)?;
        assert_eq!(parsed.backend.as_str(), "ast-grep");
        Ok(())
    }
}

#[cfg(test)]
mod gateway_profile_tests {
    use super::{Config, GatewayProfile, ProviderKind};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn gemini_and_gateway_profiles_parse_without_credentials() -> TestResult {
        let parsed: Config = toml::from_str(
            r#"schema_version = 1

[providers.catalog.gemini]
kind = "gemini"
base_url = "https://generativelanguage.googleapis.com/v1beta"
default_model = "gemini-2.5-flash"
env = "GEMINI_API_KEY"

[providers.catalog.azure]
kind = "openai"
base_url = "https://example.openai.azure.com/openai/deployments/demo"
gateway = "azure"
auth_header = "api-key"

[providers.catalog.vertex]
kind = "gemini"
base_url = "https://example.vertex.invalid/v1beta"
gateway = "vertex"
auth_header = "authorization"
auth_scheme = "Bearer"

[providers.catalog.bedrock]
kind = "anthropic"
base_url = "https://gateway.example.invalid/bedrock"
gateway = "bedrock"
"#,
        )?;
        let catalog = parsed
            .providers
            .ok_or("providers")?
            .catalog
            .ok_or("catalog")?;
        let gemini = catalog.get("gemini").ok_or("gemini")?;
        assert_eq!(gemini.kind, Some(ProviderKind::Gemini));
        assert_eq!(gemini.env.as_deref(), Some("GEMINI_API_KEY"));
        let azure = catalog.get("azure").ok_or("azure")?;
        assert_eq!(azure.gateway, Some(GatewayProfile::Azure));
        assert_eq!(azure.auth_header.as_deref(), Some("api-key"));
        let vertex = catalog.get("vertex").ok_or("vertex")?;
        assert_eq!(vertex.gateway, Some(GatewayProfile::Vertex));
        assert_eq!(vertex.auth_scheme.as_deref(), Some("Bearer"));
        let bedrock = catalog.get("bedrock").ok_or("bedrock")?;
        assert_eq!(bedrock.gateway, Some(GatewayProfile::Bedrock));
        Ok(())
    }
}
