//! Layered configuration with provenance and `explain`.
//!
//! Configuration is data, in five layers, later wins: the built-in defaults,
//! `~/.config/automata`, the workspace's `<marker>`, a project's `<marker>/projects/<name>`,
//! and the session flags on the command line.
//!
//! Three properties are the reason this crate exists, and every test in it is
//! about one of them:
//!
//! - **Nothing is hardcoded.** The defaults are a TOML file compiled in, parsed
//!   into the schema types, so a policy value is a value an operator can
//!   override rather than a constant in a function.
//! - **Every effective value has provenance.** [`Resolved::explain`] answers
//!   with the value, the layer that set it, and the values it overrode.
//! - **A malformed file names the file, the line and the key.** An unknown key
//!   is a typed refusal, never a silently ignored default.
//!
//! ```no_run
//! use automata_config::{Layers, resolve};
//!
//! let resolved = resolve(&Layers::new())?;
//! let explanation = resolved.explain("git.history")?;
//! println!("{explanation:?}");
//! # Ok::<(), automata_config::ConfigError>(())
//! ```

#![deny(missing_docs)]

pub mod bootstrap;
pub mod document;
pub mod error;
pub mod permission_policy;
#[allow(missing_docs)]
pub mod providers;
pub mod resolve;
pub mod schema;
pub mod schema_export;
pub mod socket;
pub mod trust;
pub mod watch;
pub mod workflow;
pub mod write;

pub use bootstrap::{
    BootstrapError, CONFIG_FILE, CURRENT_SCHEMA_VERSION, PERMISSIONS_FILE, Report, STATE_DIR,
    ensure_existing_layer, ensure_global, ensure_global_at, ensure_startup, ensure_startup_for,
    ensure_workspace, migrate_legacy_global, migrate_legacy_global_at,
};
pub use document::{Document, known_paths};
pub use error::{ConfigError, Line, Origin, Suggestions};
pub use permission_policy::{SettingsError, policies};
pub use providers::{ProviderTemplate, TemplateError, TemplateModel, TemplateProvider};
pub use resolve::{
    ChildPermissionLayer, DEFAULTS_TOML, Explanation, FOREIGN, GLOBAL_FOREIGN, Layers,
    PermissionLayer, Resolved, Setting, Source, child_permission_layers, defaults, defaults_table,
    defaults_text, global_config_dir, global_config_dir_in, legacy_global_config_dir,
    legacy_global_config_dir_in, managed_config_dir, managed_policy_for_root, resolve,
};
pub use schema::{
    Backend, BackendNameError, Browser, Config, CostTier, Coverage, Effective, EffectiveBrowser,
    EffectiveCoverage, EffectiveExtensionSettings, EffectiveExtensions, EffectiveGit,
    EffectiveManaged, EffectiveNetworkGrant, EffectivePermissions, EffectiveProviders,
    EffectiveRouting, EffectiveTools, EffectiveWorkspace, ExtensionSettings, Extensions,
    GatewayProfile, Git, History, Managed, Mcp, McpServer, MissingDefault, ModelPrice, ModelRoute,
    Network, NetworkGrant, PermissionMode, Permissions, PluginBuildPolicy, ProviderEntry,
    ProviderKind, Providers, Routing, Tools, Workspace,
};
pub use socket::{
    LOG_FILE, LOG_MODE, RUN_DIRECTORY, RUN_DIRECTORY_MODE, RunDirError, SOCKET_FILE, SOCKET_MODE,
    SocketError, WorkspaceSocketError, ensure_run_directory, expand_tilde, log_path, socket_path,
    state_dir, workspace_socket,
};
pub use toml::Value as SettingValue;
pub use trust::{
    Artifact, ArtifactId, ArtifactKind, Entry, HeadlessRefusal, TRUST_FILE, TRUST_WINDOW_MS,
    TrustError, TrustGate, TrustRefusal, TrustStore, Verdict, WorkspaceRecord, canonical_workspace,
    default_trust_path, headless_refusal, inventory, path_is_inside, pin, prompt_directory,
    provider_refusal,
};
pub use watch::{
    ChangeSet, ConfigWatcher, ReloadDiagnostic, ReloadOutcome, ReloadTracker, WatchBatch,
    WatchError, WatchSettings, WatchWait,
};
pub use workflow::{
    GatedWorkflows, WORKFLOW_DIRECTORY, WorkflowGateError, WorkflowLayer, WorkflowLayers,
    WorkflowSource, read_directory,
};
pub use write::{
    Layer, STARTUP_ONLY, UNSET, WriteError, WriteOutcome, Writer, content_hash, parse_value,
};
