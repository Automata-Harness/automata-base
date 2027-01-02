//! Headless embedding facade and shared library for the Replen harness.

#[path = "devbuild/mod.rs"]
pub mod devbuild;

#[cfg(feature = "full")]
#[path = "replen-addons/src/mod.rs"]
pub mod replen_addons;
#[cfg(feature = "full")]
#[path = "replen-agent/src/mod.rs"]
pub mod replen_agent;
#[cfg(feature = "full")]
#[path = "replen-agent-skills/src/mod.rs"]
pub mod replen_agent_skills;
#[cfg(feature = "full")]
#[path = "replen-app/src/mod.rs"]
pub mod replen_app;
#[cfg(feature = "full")]
#[path = "replen-bridge/src/mod.rs"]
pub mod replen_bridge;
#[cfg(feature = "full")]
#[path = "replen-budget/src/mod.rs"]
pub mod replen_budget;
#[cfg(feature = "full")]
#[path = "replen-canvas/src/mod.rs"]
pub mod replen_canvas;
#[cfg(feature = "full")]
#[path = "replen-client/src/mod.rs"]
pub mod replen_client;
#[cfg(feature = "full")]
#[path = "replen-config/src/mod.rs"]
pub mod replen_config;
#[cfg(feature = "full")]
#[path = "replen-context/src/mod.rs"]
pub mod replen_context;
#[path = "replen-core/src/mod.rs"]
pub mod replen_core;
#[cfg(feature = "full")]
#[path = "replen-coverage/src/mod.rs"]
pub mod replen_coverage;
#[cfg(feature = "full")]
#[path = "replen-decide/src/mod.rs"]
pub mod replen_decide;
#[cfg(feature = "full")]
#[path = "replen-delegates/src/mod.rs"]
pub mod replen_delegates;
#[cfg(feature = "full")]
#[path = "replen-docs/src/mod.rs"]
pub mod replen_docs;
#[cfg(feature = "full")]
#[path = "replen-embed/src/mod.rs"]
pub mod replen_embed;
#[cfg(feature = "mcp")]
#[path = "replen-errors/src/mod.rs"]
pub mod replen_errors;
#[cfg(feature = "full")]
#[path = "replen-evals/src/mod.rs"]
pub mod replen_evals;
#[cfg(feature = "full")]
#[path = "replen-events/src/mod.rs"]
pub mod replen_events;
#[cfg(feature = "full")]
#[path = "replen-extract/src/mod.rs"]
pub mod replen_extract;
#[cfg(feature = "full")]
#[path = "replen-git/src/mod.rs"]
pub mod replen_git;
#[cfg(feature = "full")]
#[path = "replen-graph/src/mod.rs"]
pub mod replen_graph;
#[cfg(feature = "full")]
#[path = "replen-index/src/mod.rs"]
pub mod replen_index;
#[cfg(feature = "full")]
#[path = "replen-instructions/src/mod.rs"]
pub mod replen_instructions;
#[cfg(feature = "full")]
#[path = "replen-kernel/src/mod.rs"]
pub mod replen_kernel;
#[cfg(feature = "full")]
#[path = "replen-knowledge/src/mod.rs"]
pub mod replen_knowledge;
#[cfg(feature = "full")]
#[path = "replen-labels/src/mod.rs"]
pub mod replen_labels;
#[cfg(feature = "full")]
#[path = "replen-lsp/src/mod.rs"]
pub mod replen_lsp;
#[cfg(feature = "mcp")]
#[path = "replen-mcp/src/mod.rs"]
pub mod replen_mcp;
#[cfg(feature = "full")]
#[path = "replen-merge/src/mod.rs"]
pub mod replen_merge;
#[cfg(feature = "mcp")]
#[path = "replen-net/src/mod.rs"]
pub mod replen_net;
#[cfg(feature = "full")]
#[path = "replen-orchestrator/src/mod.rs"]
pub mod replen_orchestrator;
#[cfg(feature = "mcp")]
#[path = "replen-permissions/src/mod.rs"]
pub mod replen_permissions;
#[cfg(feature = "full")]
#[path = "replen-plan/src/mod.rs"]
pub mod replen_plan;
#[cfg(feature = "full")]
#[path = "replen-plugins/src/mod.rs"]
pub mod replen_plugins;
#[cfg(feature = "full")]
#[path = "replen-policy/src/mod.rs"]
pub mod replen_policy;
#[cfg(feature = "full")]
#[path = "replen-proto/src/mod.rs"]
pub mod replen_proto;
#[cfg(feature = "full")]
#[path = "replen-provider/src/mod.rs"]
pub mod replen_provider;
#[cfg(feature = "full")]
#[path = "replen-pybindings/src/mod.rs"]
pub mod replen_pybindings;
#[cfg(feature = "full")]
#[path = "replen-questions/src/mod.rs"]
pub mod replen_questions;
#[cfg(feature = "mcp")]
#[path = "replen-repl-mcp/src/mod.rs"]
pub mod replen_repl_mcp;
#[cfg(feature = "full")]
#[path = "replen-repl-tools/src/mod.rs"]
pub mod replen_repl_tools;
#[cfg(feature = "full")]
#[path = "replen-research/src/mod.rs"]
pub mod replen_research;
#[cfg(feature = "full")]
#[path = "replen-resolve/src/mod.rs"]
pub mod replen_resolve;
#[cfg(feature = "full")]
#[path = "replen-roles/src/mod.rs"]
pub mod replen_roles;
#[cfg(feature = "full")]
#[path = "replen-routing/src/mod.rs"]
pub mod replen_routing;
#[cfg(feature = "mcp")]
#[path = "replen-sandbox/src/mod.rs"]
pub mod replen_sandbox;
#[cfg(feature = "full")]
#[path = "replen-scheduler/src/mod.rs"]
pub mod replen_scheduler;
#[cfg(feature = "full")]
#[path = "replen-scip/src/mod.rs"]
pub mod replen_scip;
#[cfg(feature = "mcp")]
#[path = "replen-secrets/src/mod.rs"]
pub mod replen_secrets;
#[cfg(feature = "full")]
#[path = "replen-session/src/mod.rs"]
pub mod replen_session;
#[cfg(feature = "full")]
#[path = "replen-shell/src/mod.rs"]
pub mod replen_shell;
#[cfg(feature = "full")]
#[path = "replen-skills/src/mod.rs"]
pub mod replen_skills;
#[cfg(feature = "full")]
#[path = "replen-store/src/mod.rs"]
pub mod replen_store;
#[cfg(feature = "full")]
#[path = "replen-telemetry/src/mod.rs"]
pub mod replen_telemetry;
#[cfg(any(feature = "full", test))]
#[path = "replen-testkit/src/mod.rs"]
pub mod replen_testkit;
#[cfg(feature = "full")]
#[path = "replen-tools/src/mod.rs"]
pub mod replen_tools;
#[cfg(feature = "ui")]
#[path = "replen-ui/src/mod.rs"]
pub mod replen_ui;
#[cfg(feature = "full")]
#[path = "replen-vault/src/mod.rs"]
pub mod replen_vault;
#[cfg(feature = "full")]
#[path = "replen-vault-tools/src/mod.rs"]
pub mod replen_vault_tools;
#[cfg(feature = "full")]
#[path = "replen-wasm/src/mod.rs"]
pub mod replen_wasm;
#[cfg(feature = "full")]
#[path = "replen-workflow-host/src/mod.rs"]
pub mod replen_workflow_host;
#[cfg(feature = "full")]
#[path = "replen-workspace/src/mod.rs"]
pub mod replen_workspace;

#[cfg(feature = "full")]
pub use replen_addons as addons;
#[cfg(feature = "full")]
pub use replen_agent as agent;
#[cfg(feature = "full")]
pub use replen_agent_skills as agent_skills;
#[cfg(feature = "full")]
pub use replen_app as app;
#[cfg(feature = "full")]
pub use replen_bridge as bridge;
#[cfg(feature = "full")]
pub use replen_budget as budget;
#[cfg(feature = "full")]
pub use replen_canvas as canvas;
#[cfg(feature = "full")]
pub use replen_client as client;
#[cfg(feature = "full")]
pub use replen_config as config;
#[cfg(feature = "full")]
pub use replen_context as context;
pub use replen_core as core;
#[cfg(feature = "full")]
pub use replen_coverage as coverage;
#[cfg(feature = "full")]
pub use replen_decide as decide;
#[cfg(feature = "full")]
pub use replen_delegates as delegates;
#[cfg(feature = "full")]
pub use replen_docs as docs;
#[cfg(feature = "full")]
pub use replen_embed as embed;
#[cfg(feature = "mcp")]
pub use replen_errors as errors;
#[cfg(feature = "full")]
pub use replen_evals as evals;
#[cfg(feature = "full")]
pub use replen_events as events;
#[cfg(feature = "full")]
pub use replen_extract as extract;
#[cfg(feature = "full")]
pub use replen_git as git;
#[cfg(feature = "full")]
pub use replen_graph as graph;
#[cfg(feature = "full")]
pub use replen_index as index;
#[cfg(feature = "full")]
pub use replen_instructions as instructions;
#[cfg(feature = "full")]
pub use replen_kernel as kernel;
#[cfg(feature = "full")]
pub use replen_knowledge as knowledge;
#[cfg(feature = "full")]
pub use replen_labels as labels;
#[cfg(feature = "full")]
pub use replen_lsp as lsp;
#[cfg(feature = "mcp")]
pub use replen_mcp as mcp;
#[cfg(feature = "full")]
pub use replen_merge as merge;
#[cfg(feature = "mcp")]
pub use replen_net as net;
#[cfg(feature = "full")]
pub use replen_orchestrator as orchestrator;
#[cfg(feature = "mcp")]
pub use replen_permissions as permissions;
#[cfg(feature = "full")]
pub use replen_plan as plan;
#[cfg(feature = "full")]
pub use replen_plugins as plugins;
#[cfg(feature = "full")]
pub use replen_policy as policy;
#[cfg(feature = "full")]
pub use replen_proto as proto;
#[cfg(feature = "full")]
pub use replen_provider as provider;
#[cfg(feature = "full")]
pub use replen_pybindings as pybindings;
#[cfg(feature = "full")]
pub use replen_questions as questions;
#[cfg(feature = "mcp")]
pub use replen_repl_mcp as repl_mcp;
#[cfg(feature = "full")]
pub use replen_repl_tools as repl_tools;
#[cfg(feature = "full")]
pub use replen_research as research;
#[cfg(feature = "full")]
pub use replen_resolve as resolve;
#[cfg(feature = "full")]
pub use replen_roles as roles;
#[cfg(feature = "full")]
pub use replen_routing as routing;
#[cfg(feature = "mcp")]
pub use replen_sandbox as sandbox;
#[cfg(feature = "full")]
pub use replen_scheduler as scheduler;
#[cfg(feature = "full")]
pub use replen_scip as scip;
#[cfg(feature = "mcp")]
pub use replen_secrets as secrets;
#[cfg(feature = "full")]
pub use replen_session as session;
#[cfg(feature = "full")]
pub use replen_shell as shell;
#[cfg(feature = "full")]
pub use replen_skills as skills;
#[cfg(feature = "full")]
pub use replen_store as store;
#[cfg(feature = "full")]
pub use replen_telemetry as telemetry;
#[cfg(any(feature = "full", test))]
pub use replen_testkit as testkit;
#[cfg(feature = "full")]
pub use replen_tools as tools;
#[cfg(feature = "ui")]
pub use replen_ui as ui;
#[cfg(feature = "full")]
pub use replen_vault as vault;
#[cfg(feature = "full")]
pub use replen_vault_tools as vault_tools;
#[cfg(feature = "full")]
pub use replen_wasm as wasm;
#[cfg(feature = "full")]
pub use replen_workflow_host as workflow_host;
#[cfg(feature = "full")]
pub use replen_workspace as workspace;

use std::path::{Path, PathBuf};

/// Resolve the layered configuration for a root and hold the resolved value.
#[derive(Debug, Clone)]
#[cfg(feature = "full")]
pub struct Harness {
    layers: config::Layers,
    config: config::Effective,
}

#[cfg(feature = "full")]
impl Harness {
    /// The resolved effective configuration.
    #[must_use]
    pub const fn config(&self) -> &config::Effective {
        &self.config
    }

    /// The configured layers, for permission-layer discovery.
    #[must_use]
    pub const fn layers(&self) -> &config::Layers {
        &self.layers
    }

    /// Discover an environment, workspace and permission broker for the
    /// configured workspace root.
    ///
    /// # Errors
    ///
    /// Returns the permission or configuration refusal that prevented the
    /// broker from being built.
    pub fn resolve_for(&self, root: &Path) -> Result<config::Resolved, config::ConfigError> {
        let _ = root;
        config::resolve(&self.layers)
    }
}

/// Builder for a headless harness.
#[derive(Debug, Clone, Default)]
#[cfg(feature = "full")]
pub struct HarnessBuilder {
    layers: config::Layers,
}

#[cfg(feature = "full")]
impl HarnessBuilder {
    /// Start from the built-in, global, ancestor and workspace layers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Pin the active workspace root.
    #[must_use]
    pub fn with_root(mut self, root: impl AsRef<Path>) -> Self {
        self.layers = config::Layers::discover(root.as_ref(), None);
        self
    }

    /// Add a session-layer key/value override.
    #[must_use]
    pub fn set(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.layers.set(key.into(), value.into());
        self
    }

    /// Resolve the effective configuration.
    ///
    /// # Errors
    ///
    /// Returns the typed configuration refusal that prevented resolution.
    pub fn resolve(&self) -> Result<Harness, config::ConfigError> {
        let resolved = config::resolve(&self.layers)?;
        Ok(Harness {
            layers: self.layers.clone(),
            config: resolved.config().clone(),
        })
    }
}

/// Where installed runtime assets live.
///
/// Resolution is explicit configuration first, then the installed library
/// root, then environment overrides. It never probes a source checkout layout,
/// so an embedded consumer packaged as a binary works without the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeAssets {
    /// The Python runtime package directory.
    pub python_runtime: Option<PathBuf>,
    /// The bundled REPL-Tools directory.
    pub repl_tools: Option<PathBuf>,
    /// The bundled Go plugins directory.
    pub plugins: Option<PathBuf>,
}

impl RuntimeAssets {
    /// Resolve runtime assets for an explicit installed library root and
    /// environment overrides.
    #[must_use]
    pub fn locate(installed_root: Option<&Path>) -> Self {
        let from_env = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let from_root = |relative: &str| {
            installed_root
                .map(|root| root.join(relative))
                .filter(|path| path.exists())
        };
        Self {
            python_runtime: from_env("REPLEN_PYTHON_RUNTIME")
                .or_else(|| from_root("python/replen_runtime")),
            repl_tools: from_env("REPLEN_BUNDLED_TOOLS").or_else(|| from_root("tools")),
            plugins: from_env("REPLEN_BUNDLED_PLUGINS").or_else(|| from_root("plugins")),
        }
    }
}

#[cfg(all(test, feature = "full"))]
mod tests {
    use super::*;
    use crate::replen_testkit::TempDir;

    #[test]
    fn builder_resolves_defaults_and_layer_overrides() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("facade-builder")?;
        std::fs::create_dir_all(root.path().join(".replen"))?;
        std::fs::write(
            root.path().join(".replen/config.toml"),
            r#"# workspace config
workspace = { name = "embedded" }
"#,
        )?;
        let harness = HarnessBuilder::new()
            .with_root(root.path())
            .set("git.history", "squash")
            .resolve()?;
        assert_eq!(harness.config().workspace.name, "embedded");
        assert_eq!(harness.config().git.history, config::History::Squash);
        Ok(())
    }

    #[test]
    fn runtime_assets_never_read_a_checkout_layout() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("facade-assets")?;
        let runtime = root.path().join("python/replen_runtime");
        std::fs::create_dir_all(&runtime)?;
        let assets = RuntimeAssets::locate(Some(root.path()));
        assert_eq!(assets.python_runtime.as_deref(), Some(runtime.as_path()));
        assert!(assets.repl_tools.is_none());
        Ok(())
    }

    #[test]
    fn surface_type_is_shared() {
        assert_eq!(core::Surface::ALL.len(), 3);
        assert_eq!(core::Surface::Web.as_str(), "web");
    }
}
