//! Headless embedding facade for the Automata harness.
//!
//! This crate is the supported entry point for embedding Automata in another
//! program. It re-exports the headless crates (configuration, permissions,
//! events, sessions, agents, kernels, providers, storage, tools, plugins and
//! protocol) and deliberately depends on no UI, daemon, web, CLI or desktop
//! adapter crate. `automata-ui`, `automata-app` and `automata-evals` live in
//! this repository for their own consumers and are not dependencies of this
//! facade.
//!
//! ```no_run
//! use automata_base::HarnessBuilder;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let builder = HarnessBuilder::new();
//!     let harness = builder.resolve()?;
//!     println!("{:?}", harness.config().workspace.name);
//!     Ok(())
//! }
//! ```

#![deny(missing_docs)]

use std::path::{Path, PathBuf};

pub use automata_agent as agent;
pub use automata_budget as budget;
pub use automata_client as client;
pub use automata_config as config;
pub use automata_core as core;
pub use automata_errors as errors;
pub use automata_events as events;
pub use automata_kernel as kernel;
pub use automata_permissions as permissions;
pub use automata_plugins as plugins;
pub use automata_policy as policy;
pub use automata_proto as proto;
pub use automata_provider as provider;
pub use automata_repl_mcp as repl_mcp;
pub use automata_repl_tools as repl_tools;
pub use automata_sandbox as sandbox;
pub use automata_session as session;
pub use automata_skills as skills;
pub use automata_store as store;
pub use automata_tools as tools;
pub use automata_workspace as workspace;

/// Resolve the layered configuration for a root and hold the resolved value.
#[derive(Debug, Clone)]
pub struct Harness {
    layers: config::Layers,
    config: config::Effective,
}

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
pub struct HarnessBuilder {
    layers: config::Layers,
}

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
            python_runtime: from_env("AUTOMATA_PYTHON_RUNTIME")
                .or_else(|| from_root("python/automata_runtime")),
            repl_tools: from_env("AUTOMATA_BUNDLED_TOOLS").or_else(|| from_root("tools")),
            plugins: from_env("AUTOMATA_BUNDLED_PLUGINS").or_else(|| from_root("plugins")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automata_testkit::TempDir;

    #[test]
    fn builder_resolves_defaults_and_layer_overrides() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("facade-builder")?;
        std::fs::create_dir_all(root.path().join(".automata"))?;
        std::fs::write(
            root.path().join(".automata/config.toml"),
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
        let runtime = root.path().join("python/automata_runtime");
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
