//! Out-of-process Go plugin host for Replen.
//!
//! A plugin is a standalone Go program described by `plugin.toml`. The Rust
//! host starts it, performs a line-delimited JSON handshake, validates the
//! declared capabilities and exposes typed tools, UI panes, blocks/themes and
//! observer hooks. A crashed or malformed plugin is isolated behind the host
//! boundary and reported as a typed error.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod automation;
pub mod build_cache;
pub mod intercept;
pub mod kv;
pub mod launch;
pub mod manager;
pub mod names;
pub mod registry;
pub mod runtime;
pub mod schema;
pub mod security;
pub use build_cache::{
    BuildOutcome, BuildPolicy, BuildReport, PluginBuildCache, build_source_plugin, go_version,
    source_tree_hash,
};
pub use intercept::{
    FailurePolicy, INTERCEPTION_POINTS, InterceptorDeclaration, InterceptorMetrics,
    InterceptorResponse, InterceptorRun, InterceptorStats, InterceptorTrace,
    PROTECTED_INTERCEPTION_POINTS,
};
pub use launch::{LaunchReport, PreparedLaunch};
pub use names::{canonical_action_id, canonical_plugin_name};
pub use runtime::{PluginRuntime, PluginStatus, RuntimeMetricsSnapshot, SurfacePlugin};
pub use security::{PublisherTrust, TrustAssessment};

/// Plugin host failure.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin manifest could not be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("plugin manifest is invalid: {0}")]
    Manifest(String),
    #[error("plugin digest mismatch: expected {expected}, got {actual}")]
    Digest { expected: String, actual: String },
    #[error("plugin capability denied: {0}")]
    CapabilityDenied(String),
    #[error("plugin protocol error: {0}")]
    Protocol(String),
    #[error("plugin timed out after {0} ms")]
    Timeout(u64),
    #[error("plugin storage error: {0}")]
    Storage(String),
    #[error("plugin refused: {0}")]
    Remote(String),
    #[error("plugin publisher trust error: {0}")]
    Trust(String),
    #[error("plugin signature refused: {0}")]
    Signature(String),
    #[error("plugin publisher revoked: {0}")]
    Revoked(String),
    #[error("plugin launch refused: {0}")]
    Launch(String),
    #[error("plugin registry refused: {0}")]
    Registry(String),
}

/// The closed set of UI surfaces a Go plugin may target.
///
/// Shared with configuration and the client handshake as
/// [`crate::replen_core::Surface`]; surface applicability is never a permission.
pub use crate::replen_core::Surface as PluginTarget;

/// All UI surfaces in canonical order.
#[must_use]
pub fn all_targets() -> Vec<PluginTarget> {
    crate::replen_core::Surface::ALL.to_vec()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TargetSpec {
    Word(String),
    List(Vec<PluginTarget>),
}

fn deserialize_targets<'de, D>(deserializer: D) -> Result<Vec<PluginTarget>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;
    let spec = TargetSpec::deserialize(deserializer)?;
    let targets = match spec {
        TargetSpec::Word(word) if word == "all" => all_targets(),
        TargetSpec::Word(other) => {
            return Err(D::Error::custom(format!(
                "targets must be \"all\" or a non-empty array of tui, web, gui; got {other:?}"
            )));
        }
        TargetSpec::List(list) => list,
    };
    if targets.is_empty() {
        return Err(D::Error::custom("targets must not be empty"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for target in &targets {
        if !seen.insert(*target) {
            return Err(D::Error::custom(format!(
                "duplicate plugin target {:?}",
                target.as_str()
            )));
        }
    }
    Ok(targets)
}

fn default_targets() -> Vec<PluginTarget> {
    all_targets()
}

/// Plugin manifest format version.
pub const MANIFEST_VERSION: u32 = 2;
/// Closed runtime capability set shared by manifests and registrations.
pub const RUNTIME_CAPABILITIES: [&str; 6] = [
    "tool:register",
    "command:register",
    "hook:observe",
    "automation:register",
    "storage:use",
    "interceptor:register",
];
/// Closed UI contribution capability set shared by manifests and adapters.
pub const UI_CAPABILITIES: [&str; 5] = ["ui:pane", "ui:block", "ui:theme", "ui:control", "ui:keys"];

const fn default_manifest_version() -> u32 {
    MANIFEST_VERSION
}

/// Runtime (surface-independent) part of a versioned manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePart {
    /// Explicit runtime capabilities granted to the plugin process.
    pub capabilities: Vec<String>,
}

/// One per-surface UI contribution part of a versioned manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiContribution {
    /// Explicit UI capabilities for this surface only.
    pub capabilities: Vec<String>,
}

/// One validated plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Executable path; a relative path resolves against the manifest directory.
    pub entry: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Optional BLAKE3 hex digest of the executable.
    #[serde(default)]
    pub digest: Option<String>,
    /// Internal normalized UI surface projection. The manifest declares UI
    /// surfaces through `[ui.<surface>]`; this field is kept for serialization
    /// compatibility and is always the full surface set after validation.
    #[serde(default = "default_targets", deserialize_with = "deserialize_targets")]
    pub targets: Vec<PluginTarget>,
    /// Manifest format version.
    #[serde(default = "default_manifest_version")]
    pub manifest_version: u32,
    /// Runtime part active for the workspace whenever the plugin is enabled.
    #[serde(default)]
    pub runtime: Option<RuntimePart>,
    /// Per-surface UI contributions keyed by tui/web/gui.
    #[serde(default)]
    pub ui: Option<std::collections::BTreeMap<PluginTarget, UiContribution>>,
    /// Trusted publisher name when the manifest is signed.
    #[serde(default)]
    pub publisher: Option<String>,
    /// Hex Ed25519 signature over the canonical manifest/artifact payload.
    #[serde(default)]
    pub signature: Option<String>,
    /// Host environment names allowed into the plugin (secret-shaped names
    /// are always stripped regardless of this list).
    #[serde(default)]
    pub env: Vec<String>,
    /// Refuse to launch unless a sandbox backend and launcher are active.
    #[serde(default)]
    pub require_sandbox: bool,
}

impl Serialize for PluginManifest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut state = serializer.serialize_struct("PluginManifest", 14)?;
        state.serialize_field("name", &self.name)?;
        state.serialize_field("version", &self.version)?;
        state.serialize_field("description", &self.description)?;
        state.serialize_field("entry", &self.entry)?;
        state.serialize_field("capabilities", &self.capabilities)?;
        if self.digest.is_some() {
            state.serialize_field("digest", &self.digest)?;
        }
        state.serialize_field("targets", &self.targets)?;
        state.serialize_field("manifest_version", &self.manifest_version)?;
        if self.runtime.is_some() {
            state.serialize_field("runtime", &self.runtime)?;
        }
        if self.ui.is_some() {
            state.serialize_field("ui", &self.ui)?;
        }
        if self.publisher.is_some() {
            state.serialize_field("publisher", &self.publisher)?;
        }
        if self.signature.is_some() {
            state.serialize_field("signature", &self.signature)?;
        }
        if !self.env.is_empty() {
            state.serialize_field("env", &self.env)?;
        }
        if self.require_sandbox {
            state.serialize_field("require_sandbox", &self.require_sandbox)?;
        }
        state.end()
    }
}

/// Which discovery layer a plugin came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluginScope {
    /// The workspace's `.replen/plugins`.
    Project,
    /// An ancestor directory's `.replen/plugins`.
    Ancestor,
    /// The user's `$XDG_CONFIG_HOME/replen/plugins`.
    User,
    /// The bundled plugins directory shipped with the harness.
    Bundled,
    /// An explicitly added root.
    Custom,
}

impl PluginScope {
    /// The short label listings use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Ancestor => "ancestor",
            Self::User => "user",
            Self::Bundled => "bundled",
            Self::Custom => "custom",
        }
    }
}

/// One discovered plugin.toml and the layer it came from.
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    name: String,
    path: PathBuf,
    manifest: PluginManifest,
    scope: PluginScope,
    root: PathBuf,
}

impl DiscoveredPlugin {
    /// The plugin's declared name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The manifest path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The validated manifest.
    #[must_use]
    pub const fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// The discovery scope.
    #[must_use]
    pub const fn scope(&self) -> PluginScope {
        self.scope
    }

    /// The layer root that contained the plugin.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A short source label for listings.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}/plugins", self.scope.label())
    }
}

/// A higher-precedence plugin shadowing a lower-precedence one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginShadow {
    name: String,
    kept: PathBuf,
    shadowed: PathBuf,
}

impl PluginShadow {
    /// The plugin name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The winning manifest.
    #[must_use]
    pub fn kept(&self) -> &Path {
        &self.kept
    }

    /// The shadowed manifest.
    #[must_use]
    pub fn shadowed(&self) -> &Path {
        &self.shadowed
    }
}

/// A plugin declaration refused during discovery.
#[derive(Debug)]
pub struct RefusedPlugin {
    path: PathBuf,
    error: PluginError,
}

impl RefusedPlugin {
    /// The refused manifest path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The refusal reason.
    #[must_use]
    pub const fn error(&self) -> &PluginError {
        &self.error
    }
}

impl std::fmt::Display for RefusedPlugin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.error)
    }
}

/// The roots one plugin discovery reads.
#[derive(Debug, Clone, Default)]
pub struct Discovery {
    roots: Vec<(PluginScope, PathBuf)>,
}

impl Discovery {
    /// No roots.
    #[must_use]
    pub const fn new() -> Self {
        Self { roots: Vec::new() }
    }

    /// Workspace, ancestor and global plugin roots.
    #[must_use]
    pub fn for_workspace_in(root: &Path, home: Option<&Path>, xdg_config: Option<&Path>) -> Self {
        let mut discovery = Self::new();
        for layer in crate::replen_core::extension_layers(root, home, xdg_config) {
            let scope = match layer.kind {
                crate::replen_core::ExtensionLayerKind::Workspace => PluginScope::Project,
                crate::replen_core::ExtensionLayerKind::Ancestor => PluginScope::Ancestor,
                crate::replen_core::ExtensionLayerKind::Global
                | crate::replen_core::ExtensionLayerKind::LegacyGlobal => PluginScope::User,
            };
            discovery
                .roots
                .push((scope, layer.directory.join("plugins")));
        }
        discovery
    }

    /// The standard roots plus the bundled plugin root when present.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let mut discovery = Self::for_workspace_in(root, home.as_deref(), xdg.as_deref());
        for bundled in bundled_roots() {
            if bundled.is_dir() {
                discovery.roots.push((PluginScope::Bundled, bundled));
            }
        }
        discovery
    }

    /// Add an explicit root.
    #[must_use]
    pub fn with_root(mut self, scope: PluginScope, path: impl Into<PathBuf>) -> Self {
        self.roots.push((scope, path.into()));
        self
    }

    /// The roots in precedence order.
    #[must_use]
    pub fn roots(&self) -> Vec<(PluginScope, &Path)> {
        self.roots
            .iter()
            .map(|(scope, path)| (*scope, path.as_path()))
            .collect()
    }
}

fn bundled_roots() -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os("REPLEN_BUNDLED_PLUGINS")
        && !value.is_empty()
    {
        return vec![PathBuf::from(value)];
    }
    if let Some(installed) = crate::replen_core::installed_library_root() {
        let bundled = installed.join("plugins");
        if bundled.is_dir() {
            return vec![bundled];
        }
    }
    if let Some(staged) = stage_dev_bundled_plugins() {
        return vec![staged];
    }
    let dev =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plugins")).join("../../plugins");
    dev.is_dir().then_some(dev).into_iter().collect()
}

fn dev_plugin_sources(root: &Path) -> Vec<PathBuf> {
    let checkout_root = root;
    let mut sources = Vec::new();
    for names in [
        &["replen-plugin-goal", "goal"][..],
        &["replen-plugin-todo", "todo"][..],
        &["replen-plugin-ui-panels", "ui-panels"][..],
    ] {
        if let Some(repo) =
            crate::replen_core::devbuild::find_sibling_repo(checkout_root, names, "plugin.toml")
            && !sources.contains(&repo)
        {
            sources.push(repo);
        }
    }
    let dev =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plugins")).join("../../plugins");
    if let Ok(entries) = fs::read_dir(&dev) {
        let mut dev_sources: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.join("plugin.toml").is_file())
            .collect();
        dev_sources.sort();
        for source in dev_sources {
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
    }
    sources
}

fn stage_dev_bundled_plugins() -> Option<PathBuf> {
    let checkout = crate::replen_core::devbuild::checkout_context()?;
    let sources = dev_plugin_sources(&checkout.root);
    if sources.is_empty() {
        return None;
    }
    let stage = checkout.root.join("target/dev-bundled-plugins");
    fs::create_dir_all(&stage).ok()?;
    let go_available = std::process::Command::new("go")
        .arg("version")
        .output()
        .is_ok_and(|output| output.status.success());
    let mut seen = std::collections::BTreeSet::new();
    for source in sources {
        let manifest_path = source.join("plugin.toml");
        let Ok(manifest) = PluginManifest::load_source(&manifest_path) else {
            continue;
        };
        if !seen.insert(manifest.name.clone()) {
            continue;
        }
        let entry = Path::new(&manifest.entry);
        if entry.is_absolute()
            || !entry
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            continue;
        }
        let target_dir = stage.join(&manifest.name);
        if fs::create_dir_all(&target_dir).is_err() {
            continue;
        }
        let _ = fs::copy(&manifest_path, target_dir.join("plugin.toml"));
        let binary = target_dir.join(entry);
        if let Some(parent) = binary.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let fresh =
            binary.is_file() && crate::replen_core::devbuild::binary_is_fresh(&binary, &source);
        if !fresh {
            let mut built = if go_available && source.join("go.mod").is_file() {
                let result = std::process::Command::new("go")
                    .arg("build")
                    .arg("-o")
                    .arg(&binary)
                    .arg(".")
                    .current_dir(&source)
                    .output();
                result.is_ok_and(|output| output.status.success())
            } else {
                false
            };
            if !built {
                let source_binary = source.join(entry);
                if source_binary.is_file() && fs::copy(&source_binary, &binary).is_ok() {
                    built = true;
                }
            }
            if !built {
                let _ = fs::remove_dir_all(&target_dir);
                seen.remove(&manifest.name);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(&stage) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !seen.contains(&name) {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
    }
    (!seen.is_empty()).then_some(stage)
}

/// The discovered plugin manifests, by precedence.
#[derive(Debug, Default)]
pub struct Catalog {
    plugins: std::collections::BTreeMap<String, DiscoveredPlugin>,
    shadowed: Vec<PluginShadow>,
    rejected: Vec<RefusedPlugin>,
    scanned: Vec<PathBuf>,
}

/// Configuration override for one plugin, mapped from `[extensions.plugins]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginOverride {
    /// Whether the plugin is enabled.
    pub enabled: bool,
    /// Optional strict subset of the manifest's declared targets.
    pub targets: Option<Vec<PluginTarget>>,
}

impl Catalog {
    /// Discover every plugin.toml under the roots.
    #[must_use]
    pub fn load(discovery: &Discovery) -> Self {
        let mut catalog = Self::default();
        for (scope, root) in &discovery.roots {
            if !root.is_dir() {
                continue;
            }
            catalog.scanned.push(root.clone());
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            let mut directories: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            directories.sort();
            for directory in directories {
                let Some(directory_name) = directory.file_name().map(|name| name.to_string_lossy())
                else {
                    continue;
                };
                if directory_name.starts_with('.') {
                    continue;
                }
                let path = directory.join("plugin.toml");
                if !path.is_file() {
                    continue;
                }
                match PluginManifest::load(&path) {
                    Ok(manifest) if manifest.name != directory_name => {
                        catalog.rejected.push(RefusedPlugin {
                            path,
                            error: PluginError::Manifest(format!(
                                "plugin name '{}' does not match directory '{}'",
                                manifest.name, directory_name
                            )),
                        });
                    }
                    Ok(manifest) => {
                        let plugin = DiscoveredPlugin {
                            name: manifest.name.clone(),
                            path: path.clone(),
                            manifest,
                            scope: *scope,
                            root: root.clone(),
                        };
                        if let Some(kept) = catalog.plugins.get(&plugin.name) {
                            catalog.shadowed.push(PluginShadow {
                                name: plugin.name.clone(),
                                kept: kept.path.clone(),
                                shadowed: path,
                            });
                        } else {
                            catalog.plugins.insert(plugin.name.clone(), plugin);
                        }
                    }
                    Err(error) => catalog.rejected.push(RefusedPlugin { path, error }),
                }
            }
        }
        catalog
    }

    /// Every accepted plugin, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&DiscoveredPlugin> {
        self.plugins.values().collect()
    }

    /// One plugin by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&DiscoveredPlugin> {
        self.plugins.get(name)
    }

    /// Accepted plugins whose manifest targets include `target`, sorted by name.
    #[must_use]
    pub fn for_target(&self, target: PluginTarget) -> Vec<&DiscoveredPlugin> {
        self.plugins
            .values()
            .filter(|plugin| plugin.manifest.targets_surface(target))
            .collect()
    }

    /// Accepted plugins contributing UI to `surface` after configuration narrowing.
    ///
    /// `overrides` maps a plugin name to its enabled flag and optional targets
    /// from `[extensions.plugins]`. A configured target list is intersected
    /// with the manifest's declared UI targets (never widened) and a list naming
    /// a surface the manifest does not declare contributes nothing there.
    #[must_use]
    pub fn for_surface(
        &self,
        surface: PluginTarget,
        overrides: &std::collections::BTreeMap<String, PluginOverride>,
    ) -> Vec<&DiscoveredPlugin> {
        self.plugins
            .values()
            .filter(|plugin| {
                if let Some(over) = overrides.get(plugin.name()) {
                    if !over.enabled {
                        return false;
                    }
                    if let Some(targets) = &over.targets {
                        return plugin
                            .manifest
                            .effective_targets(Some(targets))
                            .is_ok_and(|effective| effective.contains(&surface))
                            && plugin.manifest.targets_surface(surface);
                    }
                }
                plugin.manifest.targets_surface(surface)
            })
            .collect()
    }

    /// Enabled plugins owning a surface-independent runtime part.
    ///
    /// Configuration can disable a plugin, but target narrowing only filters
    /// UI contributions and never unloads the runtime process.
    #[must_use]
    pub fn for_runtime(
        &self,
        overrides: &std::collections::BTreeMap<String, PluginOverride>,
    ) -> Vec<&DiscoveredPlugin> {
        self.plugins
            .values()
            .filter(|plugin| {
                overrides.get(plugin.name()).is_none_or(|over| over.enabled)
                    && !plugin.manifest.runtime_capabilities().is_empty()
            })
            .collect()
    }

    /// Plugins owning a runtime part for a headless session with no surface.
    #[must_use]
    pub fn for_headless(&self) -> Vec<&DiscoveredPlugin> {
        self.plugins
            .values()
            .filter(|plugin| !plugin.manifest.runtime_capabilities().is_empty())
            .collect()
    }

    /// Shadowed lower-precedence manifests.
    #[must_use]
    pub fn shadowed(&self) -> &[PluginShadow] {
        &self.shadowed
    }

    /// Refused manifests.
    #[must_use]
    pub fn refused(&self) -> &[RefusedPlugin] {
        &self.rejected
    }

    /// Roots that existed and were scanned.
    #[must_use]
    pub fn scanned(&self) -> &[PathBuf] {
        &self.scanned
    }
}

/// One tool a plugin registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// One UI pane a plugin registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneDescriptor {
    pub id: String,
    pub title: String,
}

/// One control surface a plugin registers for UI customization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlDescriptor {
    pub id: String,
    #[serde(default)]
    pub label: String,
}

/// One UI block kind a plugin registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDescriptor {
    pub kind: String,
    #[serde(default)]
    pub fallback: String,
}

/// One executable keybinding registered by a UI plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginKeybinding {
    /// Stable action id, usually namespaced (`replen-ui.cycle-theme`).
    pub id: String,
    /// Human label shown in palette/help.
    pub label: String,
    /// Default key bindings; user/built-in keys always win.
    #[serde(default)]
    pub keys: Vec<String>,
    /// Optional context: `global`, `conversation`, or a plugin pane id.
    #[serde(default)]
    pub context: Option<String>,
}

/// Closed command context vocabulary.
pub const COMMAND_CONTEXTS: [&str; 4] = ["global", "conversation", "palette", "slash"];
/// Closed event topic catalog accepted by plugin event subscriptions.
pub const EVENT_TOPICS: [&str; 12] = [
    "session.created",
    "session.started",
    "session.finished",
    "turn.started",
    "turn.finished",
    "message.appended",
    "tool.called",
    "tool.completed",
    "permission.requested",
    "plugin.action",
    "command.invoked",
    "automation.triggered",
];

/// One command contributed by a plugin to palettes, slash and keybindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCommand {
    /// Stable namespaced command id (for example `replen-ui.status`).
    pub id: String,
    /// Human title shown in palettes.
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Allowed command contexts.
    pub contexts: Vec<String>,
    /// Surfaces exposing the command; a subset of declared UI targets.
    pub surfaces: Vec<PluginTarget>,
    /// Whether the command is listed in command palettes.
    #[serde(default)]
    pub palette: bool,
    /// Optional slash spelling beginning with `/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slash: Option<String>,
    /// Optional keybinding declarations for the command.
    #[serde(default)]
    pub keys: Vec<String>,
}

/// Delivery ordering preference for one event subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventDelivery {
    /// Deliver matching events in observed sequence order.
    #[default]
    Ordered,
    /// Best-effort delivery allowed to drop under pressure.
    BestEffort,
}

/// One typed event subscription declared at plugin registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEventSubscription {
    /// Typed event topic from the closed catalog.
    pub topic: String,
    /// Optional top-level/dotted payload field equality filters.
    #[serde(default)]
    pub filters: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub delivery: EventDelivery,
}

/// Closed set of host effects a plugin keybinding or command may request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostEffect {
    ApplyStyle {
        style: String,
    },
    ApplyTheme {
        theme: String,
    },
    Notify {
        text: String,
    },
    OpenPane {
        pane: String,
    },
    PaletteCommand {
        id: String,
    },
    /// Invoke another registered plugin command through the host runtime.
    DispatchCommand {
        command: String,
    },
    /// Open a fresh session through the host snapshot/action contract.
    NewSession,
    /// Select an existing session by id through the host contract.
    SelectSession {
        session: String,
    },
    /// Cancel the active run through the host contract.
    Cancel,
    /// Ask the host to perform one typed `session.goal` operation.
    GoalAction {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        objective: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turns: Option<u32>,
    },
}

/// Registration returned by `plugin.register`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRegistration {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub tools: Vec<ToolDescriptor>,
    #[serde(default)]
    pub panes: Vec<PaneDescriptor>,
    #[serde(default)]
    pub blocks: Vec<BlockDescriptor>,
    #[serde(default)]
    pub themes: Vec<Value>,
    #[serde(default)]
    pub controls: Vec<ControlDescriptor>,
    #[serde(default)]
    pub keybindings: Vec<PluginKeybinding>,
    #[serde(default)]
    pub commands: Vec<PluginCommand>,
    #[serde(default)]
    pub event_subscriptions: Vec<PluginEventSubscription>,
    #[serde(default)]
    pub interceptors: Vec<intercept::InterceptorDeclaration>,
}

/// A running plugin process under host control.
pub struct PluginHost {
    manifest_path: PathBuf,
    manifest: PluginManifest,
    executable: PathBuf,
    runtime_dir: PathBuf,
    host_env: Vec<(OsString, OsString)>,
    launch_report: launch::LaunchReport,
    stderr_logs: Arc<Mutex<VecDeque<String>>>,
    child: Child,
    stdin: BufWriter<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    timeout_ms: u64,
    registration: PluginRegistration,
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginHost")
            .field("manifest", &self.manifest)
            .field("registration", &self.registration)
            .field("launch", &self.launch_report)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapabilityKind {
    Runtime,
    Ui,
}

fn is_runtime_capability(capability: &str) -> bool {
    RUNTIME_CAPABILITIES.contains(&capability)
}

fn is_ui_capability(capability: &str) -> bool {
    UI_CAPABILITIES.contains(&capability)
}

fn validate_capability_list(
    capabilities: &[String],
    path: &str,
    expected: CapabilityKind,
) -> Result<(), PluginError> {
    let mut seen = std::collections::BTreeSet::new();
    for capability in capabilities {
        if capability.is_empty() || capability.chars().any(char::is_control) {
            return Err(PluginError::Manifest(format!(
                "{path} contains an empty or control-character capability"
            )));
        }
        if !seen.insert(capability) {
            return Err(PluginError::Manifest(format!(
                "{path} duplicates capability `{capability}`"
            )));
        }
        match expected {
            CapabilityKind::Runtime if !is_runtime_capability(capability) => {
                return Err(PluginError::Manifest(format!(
                    "{path} contains unknown runtime capability `{capability}`"
                )));
            }
            CapabilityKind::Ui if !is_ui_capability(capability) => {
                return Err(PluginError::Manifest(format!(
                    "{path} contains unknown ui capability `{capability}`"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

impl PluginManifest {
    /// Validate manifest version, contribution parts, capability sets and targets.
    ///
    /// # Errors
    ///
    /// Returns [`PluginError::Manifest`] for unsupported versions, empty or
    /// duplicate declarations, unknown capability/part kinds or field conflicts.
    pub fn validate(&self) -> Result<(), PluginError> {
        self.validate_identity()?;
        self.validate_env()?;
        self.validate_version()?;
        self.validate_versioned()
    }

    fn validate_identity(&self) -> Result<(), PluginError> {
        match (&self.publisher, &self.signature) {
            (Some(publisher), Some(signature)) => {
                if publisher.trim().is_empty() || publisher.chars().any(char::is_control) {
                    return Err(PluginError::Manifest(String::from(
                        "publisher must be a non-empty name without control characters",
                    )));
                }
                if signature.len() != security::SIGNATURE_BYTES * 2
                    || !signature.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(PluginError::Manifest(format!(
                        "signature must be {} hex characters for Ed25519",
                        security::SIGNATURE_BYTES * 2
                    )));
                }
                Ok(())
            }
            (None, None) => Ok(()),
            _ => Err(PluginError::Manifest(String::from(
                "publisher and signature must be declared together",
            ))),
        }
    }

    fn validate_env(&self) -> Result<(), PluginError> {
        if self.env.len() > 16 {
            return Err(PluginError::Manifest(String::from(
                "env may list at most 16 host variable names",
            )));
        }
        let mut seen_env = std::collections::BTreeSet::new();
        for name in &self.env {
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
                || !seen_env.insert(name.as_str())
            {
                return Err(PluginError::Manifest(format!(
                    "env entries must be unique uppercase ASCII variable names: {name:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_version(&self) -> Result<(), PluginError> {
        if self.manifest_version != MANIFEST_VERSION {
            return Err(PluginError::Manifest(format!(
                "unsupported manifest_version {}; the supported plugin manifest uses manifest_version = {MANIFEST_VERSION}",
                self.manifest_version
            )));
        }
        Ok(())
    }

    fn validate_versioned(&self) -> Result<(), PluginError> {
        if !self.capabilities.is_empty() {
            return Err(PluginError::Manifest(String::from(
                "a plugin manifest declares capabilities under [runtime] or [ui.<surface>], not a top-level capabilities list",
            )));
        }
        if self.targets != all_targets() {
            return Err(PluginError::Manifest(String::from(
                "a plugin manifest declares UI surfaces under [ui.<surface>], not top-level targets",
            )));
        }
        if self.runtime.is_none() && self.ui.is_none() {
            return Err(PluginError::Manifest(String::from(
                "a plugin manifest requires a [runtime] or [ui.<surface>] contribution",
            )));
        }
        if let Some(runtime) = &self.runtime {
            if runtime.capabilities.is_empty() {
                return Err(PluginError::Manifest(String::from(
                    "runtime.capabilities must not be empty",
                )));
            }
            validate_capability_list(
                &runtime.capabilities,
                "runtime.capabilities",
                CapabilityKind::Runtime,
            )?;
        }
        if let Some(ui) = &self.ui {
            if ui.is_empty() {
                return Err(PluginError::Manifest(String::from(
                    "ui must declare at least one tui, web or gui surface",
                )));
            }
            for (target, contribution) in ui {
                let path = format!("ui.{}.capabilities", target.as_str());
                if contribution.capabilities.is_empty() {
                    return Err(PluginError::Manifest(format!("{path} must not be empty")));
                }
                validate_capability_list(&contribution.capabilities, &path, CapabilityKind::Ui)?;
            }
        }
        Ok(())
    }

    /// Runtime capabilities active for the plugin process independent of surface.
    #[must_use]
    pub fn runtime_capabilities(&self) -> Vec<String> {
        self.runtime
            .as_ref()
            .map_or_else(Vec::new, |part| part.capabilities.clone())
    }

    /// UI capabilities granted to one surface contribution.
    #[must_use]
    pub fn ui_capabilities(&self, surface: PluginTarget) -> Vec<String> {
        self.ui
            .as_ref()
            .and_then(|ui| ui.get(&surface))
            .map_or_else(Vec::new, |part| part.capabilities.clone())
    }

    /// Declared UI surfaces sorted in canonical surface order.
    #[must_use]
    pub fn ui_targets(&self) -> Vec<PluginTarget> {
        let Some(ui) = &self.ui else {
            return Vec::new();
        };
        PluginTarget::ALL
            .into_iter()
            .filter(|target| ui.contains_key(target))
            .collect()
    }

    /// Effective capabilities across runtime and UI parts for diagnostics.
    #[must_use]
    pub fn declared_capabilities(&self) -> Vec<String> {
        let mut capabilities = self.runtime_capabilities();
        for target in self.ui_targets() {
            for capability in self.ui_capabilities(target) {
                if !capabilities.contains(&capability) {
                    capabilities.push(capability);
                }
            }
        }
        capabilities
    }

    /// Load and validate a manifest without requiring its executable to exist.
    ///
    /// Source plugins are shipped as `plugin.toml` plus Go sources; the
    /// executable is produced into the ignored build cache before the strict
    /// [`PluginManifest::load`] path accepts the plugin for discovery.
    ///
    /// # Errors
    ///
    /// Returns an error when the file is unreadable or violates the manifest
    /// contract (`name`, `entry`, `targets`).
    pub fn load_source(path: &Path) -> Result<Self, PluginError> {
        let text = fs::read_to_string(path)?;
        let manifest: Self =
            toml::from_str(&text).map_err(|error| PluginError::Manifest(error.to_string()))?;
        if manifest.name.trim().is_empty() || manifest.entry.trim().is_empty() {
            return Err(PluginError::Manifest(String::from(
                "`name` and `entry` are required",
            )));
        }
        manifest.validate()?;
        Ok(manifest)
    }

    /// Load and validate a `plugin.toml` manifest.
    ///
    /// # Errors
    ///
    /// Returns an error when the file is unreadable, has unknown/missing keys,
    /// or names a missing executable.
    pub fn load(path: &Path) -> Result<Self, PluginError> {
        let manifest = Self::load_source(path)?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let executable = if Path::new(&manifest.entry).is_absolute() {
            PathBuf::from(&manifest.entry)
        } else {
            base.join(&manifest.entry)
        };
        if !executable.is_file() {
            return Err(PluginError::Manifest(format!(
                "entry executable `{}` does not exist",
                executable.display()
            )));
        }
        if let Some(expected) = &manifest.digest {
            let bytes = fs::read(&executable)?;
            let actual = blake3::hash(&bytes).to_hex().to_string();
            if &actual != expected {
                return Err(PluginError::Digest {
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        Ok(manifest)
    }

    /// Resolve the executable path relative to the manifest directory.
    #[must_use]
    pub fn executable(&self, manifest_path: &Path) -> PathBuf {
        if Path::new(&self.entry).is_absolute() {
            PathBuf::from(&self.entry)
        } else {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(&self.entry)
        }
    }

    /// Whether a capability is declared in the runtime or any UI part.
    #[must_use]
    pub fn allows(&self, capability: &str) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|part| part.capabilities.iter().any(|item| item == capability))
            || self.ui.as_ref().is_some_and(|ui| {
                ui.values()
                    .any(|part| part.capabilities.iter().any(|item| item == capability))
            })
    }

    /// Whether this plugin contributes UI to a surface.
    #[must_use]
    pub fn targets_surface(&self, target: PluginTarget) -> bool {
        self.ui_targets().contains(&target)
    }

    /// Effective targets when a config override narrows the manifest set.
    ///
    /// The override is an intersection: config may narrow or disable but never
    /// invent a target the manifest did not declare. `None` keeps the manifest
    /// targets. An intersection that would be empty is refused.
    ///
    /// # Errors
    ///
    /// Returns [`PluginError::Manifest`] when the override leaves no target or
    /// names a target outside the manifest set.
    pub fn effective_targets(
        &self,
        override_targets: Option<&[PluginTarget]>,
    ) -> Result<Vec<PluginTarget>, PluginError> {
        let declared = self.ui_targets();
        let Some(override_targets) = override_targets else {
            return Ok(declared);
        };
        if override_targets.is_empty() {
            return Err(PluginError::Manifest(String::from(
                "configured plugin targets must not be empty; use enabled = false to disable",
            )));
        }
        for target in override_targets {
            if !declared.contains(target) {
                return Err(PluginError::Manifest(format!(
                    "configured target `{}` is not declared by the plugin manifest",
                    target.as_str()
                )));
            }
        }
        let mut effective: Vec<PluginTarget> = declared
            .iter()
            .copied()
            .filter(|target| override_targets.contains(target))
            .collect();
        effective.sort();
        effective.dedup();
        Ok(effective)
    }
}

const fn empty_registration() -> PluginRegistration {
    PluginRegistration {
        name: String::new(),
        version: String::new(),
        tools: Vec::new(),
        panes: Vec::new(),
        blocks: Vec::new(),
        themes: Vec::new(),
        controls: Vec::new(),
        keybindings: Vec::new(),
        commands: Vec::new(),
        event_subscriptions: Vec::new(),
        interceptors: Vec::new(),
    }
}

const MAX_LOG_LINES: usize = 32;
const MAX_LOG_LINE_CHARS: usize = 512;

/// Redact credential-shaped values before a plugin log line is retained.
#[must_use]
pub fn redact_plugin_log(line: &str) -> String {
    let mut out = String::new();
    for (index, token) in line.split_whitespace().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let upper = token.to_ascii_uppercase();
        let assignment_secret = token
            .split_once('=')
            .is_some_and(|(name, _)| launch::is_secret_env_name(name));
        let looks_secret = token.starts_with("sk-")
            || token.starts_with("ghp_")
            || token.starts_with("xoxb-")
            || token.starts_with("Bearer")
            || assignment_secret
            || upper.contains("API_KEY=")
            || upper.contains("TOKEN=");
        if looks_secret {
            out.push_str("[redacted]");
        } else {
            out.push_str(token);
        }
        if out.chars().count() >= MAX_LOG_LINE_CHARS {
            break;
        }
    }
    out.chars().take(MAX_LOG_LINE_CHARS).collect()
}

fn spawn_log_reader(stderr: Option<ChildStderr>) -> Arc<Mutex<VecDeque<String>>> {
    let logs = Arc::new(Mutex::new(VecDeque::new()));
    let Some(stderr) = stderr else {
        return logs;
    };
    let sink = Arc::clone(&logs);
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            let redacted = redact_plugin_log(&line);
            if let Ok(mut guard) = sink.lock() {
                if guard.len() == MAX_LOG_LINES {
                    guard.pop_front();
                }
                guard.push_back(redacted);
            }
        }
    });
    logs
}

type SpawnedHost = (
    Child,
    BufWriter<ChildStdin>,
    Receiver<String>,
    Arc<Mutex<VecDeque<String>>>,
    launch::LaunchReport,
);

fn start_prepared(prepared: launch::PreparedLaunch) -> Result<SpawnedHost, PluginError> {
    let mut command = prepared.command;
    let mut child = command.spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| PluginError::Protocol(String::from("plugin stdin unavailable")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| PluginError::Protocol(String::from("plugin stdout unavailable")))?;
    let logs = spawn_log_reader(child.stderr.take());
    let (sender, lines) = mpsc::channel();
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    Ok((child, BufWriter::new(stdin), lines, logs, prepared.report))
}

fn default_runtime_dir(manifest_path: &Path, name: &str) -> PathBuf {
    let key = blake3::hash(manifest_path.to_string_lossy().as_bytes())
        .to_hex()
        .to_string();
    std::env::temp_dir()
        .join("replen-plugin-runtime")
        .join(format!("{}-{name}-{}", std::process::id(), &key[..12]))
}

fn validate_safe_name(value: &str, max: usize) -> Result<(), String> {
    if value.is_empty()
        || value.len() > max
        || !value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
    {
        Err(format!("must be 1..={max} lowercase identifier bytes"))
    } else {
        Ok(())
    }
}

fn validate_effect_name(value: &str, label: &str) -> Result<(), PluginError> {
    validate_safe_name(value, 128)
        .map_err(|reason| PluginError::Protocol(format!("invalid host effect {label}: {reason}")))
}

fn validate_bounded_text(value: &str, label: &str, max: usize) -> Result<(), PluginError> {
    if value.len() > max || value.contains('\0') {
        return Err(PluginError::Protocol(format!(
            "invalid host effect {label}: exceeds {max} bytes or contains NUL"
        )));
    }
    Ok(())
}

/// Validate one typed host effect field and size constraint.
///
/// # Errors
///
/// Returns a protocol error for unknown/empty identifiers or oversized text.
pub fn validate_host_effect(effect: &HostEffect) -> Result<(), PluginError> {
    match effect {
        HostEffect::ApplyStyle { style } => validate_effect_name(style, "style"),
        HostEffect::ApplyTheme { theme } => validate_effect_name(theme, "theme"),
        HostEffect::OpenPane { pane } => validate_effect_name(pane, "pane"),
        HostEffect::PaletteCommand { id } => validate_effect_name(id, "palette command"),
        HostEffect::DispatchCommand { command } => {
            validate_effect_name(command, "dispatch command")
        }
        HostEffect::Notify { text } => validate_bounded_text(text, "notify text", 4_096),
        HostEffect::GoalAction {
            action,
            objective,
            evidence,
            ..
        } => {
            validate_effect_name(action, "goal action")?;
            if let Some(objective) = objective {
                validate_bounded_text(objective, "goal objective", 4_096)?;
            }
            if let Some(evidence) = evidence {
                validate_bounded_text(evidence, "goal evidence", 4_096)?;
            }
            Ok(())
        }
        HostEffect::SelectSession { session } => validate_bounded_text(session, "session id", 128),
        HostEffect::NewSession | HostEffect::Cancel => Ok(()),
    }
}

fn parse_host_effects(value: Value) -> Result<Vec<HostEffect>, PluginError> {
    let effects: Vec<HostEffect> = serde_json::from_value(value)
        .map_err(|error| PluginError::Protocol(format!("invalid plugin effects: {error}")))?;
    for effect in &effects {
        validate_host_effect(effect)?;
    }
    Ok(effects)
}

/// Validate a plugin's registration against its manifest-declared capabilities.
///
/// A manifest grants only the capabilities it declares; an omitted capability
/// refuses the corresponding registration kind rather than silently allowing
/// the plugin to expose it.
///
/// # Errors
///
/// Returns [`PluginError::CapabilityDenied`] when the registration declares a
/// surface the manifest did not request, or [`PluginError::Protocol`] when the
/// registration itself is malformed.
pub fn validate_registration(
    manifest: &PluginManifest,
    registration: &PluginRegistration,
) -> Result<(), PluginError> {
    validate_registration_capabilities(manifest, registration)?;
    validate_interceptors(registration)?;
    validate_keybindings(registration)?;
    let declared_surfaces = manifest.ui_targets();
    validate_commands(registration, &declared_surfaces)?;
    validate_event_subscriptions(registration)
}

fn validate_registration_capabilities(
    manifest: &PluginManifest,
    registration: &PluginRegistration,
) -> Result<(), PluginError> {
    if !registration.tools.is_empty() && !manifest.allows("tool:register") {
        return Err(PluginError::CapabilityDenied(String::from("tool:register")));
    }
    if !registration.panes.is_empty() && !manifest.allows("ui:pane") {
        return Err(PluginError::CapabilityDenied(String::from("ui:pane")));
    }
    if !registration.blocks.is_empty() && !manifest.allows("ui:block") {
        return Err(PluginError::CapabilityDenied(String::from("ui:block")));
    }
    if !registration.themes.is_empty() && !manifest.allows("ui:theme") {
        return Err(PluginError::CapabilityDenied(String::from("ui:theme")));
    }
    if !registration.controls.is_empty() && !manifest.allows("ui:control") {
        return Err(PluginError::CapabilityDenied(String::from("ui:control")));
    }
    if !registration.keybindings.is_empty() && !manifest.allows("ui:keys") {
        return Err(PluginError::CapabilityDenied(String::from("ui:keys")));
    }
    if !registration.commands.is_empty() && !manifest.allows("command:register") {
        return Err(PluginError::CapabilityDenied(String::from(
            "command:register",
        )));
    }
    if !registration.event_subscriptions.is_empty() && !manifest.allows("hook:observe") {
        return Err(PluginError::CapabilityDenied(String::from("hook:observe")));
    }
    if !registration.interceptors.is_empty() && !manifest.allows("interceptor:register") {
        return Err(PluginError::CapabilityDenied(String::from(
            "interceptor:register",
        )));
    }
    Ok(())
}

fn validate_interceptors(registration: &PluginRegistration) -> Result<(), PluginError> {
    if registration.interceptors.len() > 16 {
        return Err(PluginError::Protocol(String::from(
            "plugin may register at most 16 interceptors",
        )));
    }
    let mut seen_interceptors = std::collections::BTreeSet::new();
    for declaration in &registration.interceptors {
        intercept::validate_interceptor_declaration(declaration)?;
        if !seen_interceptors.insert(declaration.id.clone()) {
            return Err(PluginError::Protocol(format!(
                "duplicate plugin interceptor id `{}`",
                declaration.id
            )));
        }
    }
    Ok(())
}

fn validate_keybindings(registration: &PluginRegistration) -> Result<(), PluginError> {
    let mut seen_ids = std::collections::BTreeSet::new();
    let mut seen_keys = std::collections::BTreeSet::new();
    for binding in &registration.keybindings {
        if binding.id.trim().is_empty() || binding.label.trim().is_empty() {
            return Err(PluginError::Protocol(String::from(
                "plugin keybinding requires non-empty id and label",
            )));
        }
        if !seen_ids.insert(binding.id.clone()) {
            return Err(PluginError::Protocol(format!(
                "duplicate plugin keybinding id `{}`",
                binding.id
            )));
        }
        for key in &binding.keys {
            if key.trim().is_empty() {
                return Err(PluginError::Protocol(format!(
                    "plugin keybinding `{}` has an empty key",
                    binding.id
                )));
            }
            if !seen_keys.insert((binding.context.clone().unwrap_or_default(), key.clone())) {
                return Err(PluginError::Protocol(format!(
                    "plugin keybinding key `{key}` is declared twice in one plugin"
                )));
            }
        }
    }
    Ok(())
}

fn validate_commands(
    registration: &PluginRegistration,
    declared_surfaces: &[PluginTarget],
) -> Result<(), PluginError> {
    let mut seen_commands = std::collections::BTreeSet::new();
    let mut seen_slashes = std::collections::BTreeSet::new();
    for command in &registration.commands {
        validate_command_identity(command, &mut seen_commands)?;
        validate_command_contexts(command)?;
        validate_command_surfaces(command, declared_surfaces)?;
        validate_command_slash(command, &mut seen_slashes)?;
        validate_command_keys(command)?;
    }
    Ok(())
}

fn validate_command_identity(
    command: &PluginCommand,
    seen_commands: &mut std::collections::BTreeSet<String>,
) -> Result<(), PluginError> {
    validate_safe_name(&command.id, 64)
        .map_err(|reason| PluginError::Protocol(format!("plugin command id: {reason}")))?;
    if command.title.trim().is_empty() {
        return Err(PluginError::Protocol(format!(
            "plugin command `{}` requires a non-empty title",
            command.id
        )));
    }
    if !seen_commands.insert(command.id.clone()) {
        return Err(PluginError::Protocol(format!(
            "duplicate plugin command id `{}`",
            command.id
        )));
    }
    Ok(())
}

fn validate_command_contexts(command: &PluginCommand) -> Result<(), PluginError> {
    if command.contexts.is_empty() {
        return Err(PluginError::Protocol(format!(
            "plugin command `{}` requires at least one context",
            command.id
        )));
    }
    let mut seen_contexts = std::collections::BTreeSet::new();
    for context in &command.contexts {
        if !COMMAND_CONTEXTS.contains(&context.as_str()) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` has unknown context `{context}`",
                command.id
            )));
        }
        if !seen_contexts.insert(context) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` duplicates context `{context}`",
                command.id
            )));
        }
    }
    Ok(())
}

fn validate_command_surfaces(
    command: &PluginCommand,
    declared_surfaces: &[PluginTarget],
) -> Result<(), PluginError> {
    if command.surfaces.is_empty() {
        return Err(PluginError::Protocol(format!(
            "plugin command `{}` requires at least one surface",
            command.id
        )));
    }
    let mut seen_surfaces = std::collections::BTreeSet::new();
    for target in &command.surfaces {
        if !declared_surfaces.contains(target) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` names undeclared surface `{}`",
                command.id,
                target.as_str()
            )));
        }
        if !seen_surfaces.insert(*target) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` duplicates surface `{}`",
                command.id,
                target.as_str()
            )));
        }
    }
    Ok(())
}

fn validate_command_slash(
    command: &PluginCommand,
    seen_slashes: &mut std::collections::BTreeSet<String>,
) -> Result<(), PluginError> {
    let Some(slash) = &command.slash else {
        return Ok(());
    };
    let Some(name) = slash.strip_prefix('/') else {
        return Err(PluginError::Protocol(format!(
            "plugin command `{}` slash must begin with '/'",
            command.id
        )));
    };
    if name.is_empty()
        || name.len() > 32
        || !name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
    {
        return Err(PluginError::Protocol(format!(
            "plugin command `{}` has invalid slash spelling",
            command.id
        )));
    }
    if !seen_slashes.insert(slash.clone()) {
        return Err(PluginError::Protocol(format!(
            "duplicate plugin command slash `{slash}`"
        )));
    }
    Ok(())
}

fn validate_command_keys(command: &PluginCommand) -> Result<(), PluginError> {
    let mut seen_command_keys = std::collections::BTreeSet::new();
    for key in &command.keys {
        if key.trim().is_empty() || key.len() > 64 || key.chars().any(char::is_control) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` has an invalid key",
                command.id
            )));
        }
        if !seen_command_keys.insert(key) {
            return Err(PluginError::Protocol(format!(
                "plugin command `{}` duplicates key `{key}`",
                command.id
            )));
        }
    }
    Ok(())
}

fn validate_event_subscriptions(registration: &PluginRegistration) -> Result<(), PluginError> {
    let mut seen_topics = std::collections::BTreeSet::new();
    for subscription in &registration.event_subscriptions {
        if !EVENT_TOPICS.contains(&subscription.topic.as_str()) {
            return Err(PluginError::Protocol(format!(
                "unknown plugin event topic `{}`",
                subscription.topic
            )));
        }
        if !seen_topics.insert(subscription.topic.clone()) {
            return Err(PluginError::Protocol(format!(
                "duplicate plugin event subscription `{}`",
                subscription.topic
            )));
        }
        if subscription.filters.len() > 16 {
            return Err(PluginError::Protocol(format!(
                "plugin event subscription `{}` has more than 16 filters",
                subscription.topic
            )));
        }
        for (field, expected) in &subscription.filters {
            if field.is_empty()
                || field.len() > 64
                || !field.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'_' | b'-')
                })
            {
                return Err(PluginError::Protocol(format!(
                    "plugin event subscription `{}` has invalid filter field `{field}`",
                    subscription.topic
                )));
            }
            if expected.len() > 256 || expected.chars().any(char::is_control) {
                return Err(PluginError::Protocol(format!(
                    "plugin event subscription `{}` filter `{field}` has an invalid value",
                    subscription.topic
                )));
            }
        }
    }
    Ok(())
}

impl PluginHost {
    /// Spawn the plugin named by `manifest_path`, perform the handshake and
    /// validate its registration against the manifest capabilities.
    ///
    /// # Errors
    ///
    /// Returns an error for manifest, process, protocol or capability failures.
    pub fn spawn(manifest_path: &Path) -> Result<Self, PluginError> {
        Self::spawn_with_timeout(manifest_path, 5_000)
    }

    /// Spawn with an explicit request timeout.
    ///
    /// # Errors
    ///
    /// As [`PluginHost::spawn`].
    pub fn spawn_with_timeout(manifest_path: &Path, timeout_ms: u64) -> Result<Self, PluginError> {
        let manifest = PluginManifest::load(manifest_path)?;
        let executable = manifest.executable(manifest_path);
        let runtime_dir = default_runtime_dir(manifest_path, &manifest.name);
        Self::start(
            manifest_path,
            manifest,
            executable,
            timeout_ms,
            runtime_dir,
            launch::host_environment(),
        )
    }

    /// Spawn a source manifest with an executable resolved from the ignored
    /// build cache instead of the plugin layer.
    ///
    /// The manifest is validated without requiring its tracked entry to exist;
    /// the cache artifact's digest was verified by the build resolver before
    /// this call. A manifest digest pin is still enforced against the supplied
    /// executable.
    ///
    /// # Errors
    ///
    /// Returns an error for manifest, digest, process, protocol or capability
    /// failures.
    pub fn spawn_with_executable(
        manifest_path: &Path,
        executable: &Path,
        timeout_ms: u64,
    ) -> Result<Self, PluginError> {
        let manifest = PluginManifest::load_source(manifest_path)?;
        if !executable.is_file() {
            return Err(PluginError::Manifest(format!(
                "resolved plugin executable `{}` does not exist",
                executable.display()
            )));
        }
        if let Some(expected) = &manifest.digest {
            let bytes = fs::read(executable)?;
            let actual = blake3::hash(&bytes).to_hex().to_string();
            if &actual != expected {
                return Err(PluginError::Digest {
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        let runtime_dir = default_runtime_dir(manifest_path, &manifest.name);
        Self::spawn_with_executable_in(
            manifest_path,
            executable,
            timeout_ms,
            &runtime_dir,
            &launch::host_environment(),
        )
    }

    /// Spawn with an explicit runtime directory and host environment snapshot.
    ///
    /// Used by the daemon runtime so each plugin has a stable per-workspace
    /// runtime directory, and by tests that supply a controlled host env.
    ///
    /// # Errors
    ///
    /// Returns manifest, digest, launch, process, protocol or capability
    /// failures.
    pub fn spawn_with_executable_in(
        manifest_path: &Path,
        executable: &Path,
        timeout_ms: u64,
        runtime_dir: &Path,
        host_env: &[(OsString, OsString)],
    ) -> Result<Self, PluginError> {
        let manifest = PluginManifest::load_source(manifest_path)?;
        if !executable.is_file() {
            return Err(PluginError::Manifest(format!(
                "resolved plugin executable {} does not exist",
                executable.display()
            )));
        }
        if let Some(expected) = &manifest.digest {
            let bytes = fs::read(executable)?;
            let actual = blake3::hash(&bytes).to_hex().to_string();
            if &actual != expected {
                return Err(PluginError::Digest {
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        Self::start(
            manifest_path,
            manifest,
            executable.to_path_buf(),
            timeout_ms,
            runtime_dir.to_path_buf(),
            host_env.to_vec(),
        )
    }

    fn start(
        manifest_path: &Path,
        manifest: PluginManifest,
        executable: PathBuf,
        timeout_ms: u64,
        runtime_dir: PathBuf,
        host_env: Vec<(OsString, OsString)>,
    ) -> Result<Self, PluginError> {
        let plugin_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        let prepared =
            launch::prepare(&manifest, &executable, plugin_dir, &runtime_dir, &host_env)?;
        let (child, stdin, lines, stderr_logs, launch_report) = start_prepared(prepared)?;
        let mut host = Self {
            manifest_path: manifest_path.to_path_buf(),
            manifest,
            executable,
            runtime_dir,
            host_env,
            launch_report,
            stderr_logs,
            child,
            stdin,
            lines,
            next_id: 1,
            timeout_ms,
            registration: empty_registration(),
        };
        let registration = host.register()?;
        host.validate_registration(&registration)?;
        host.registration = registration;
        Ok(host)
    }

    fn register(&mut self) -> Result<PluginRegistration, PluginError> {
        let value = self.call(
            "plugin.register",
            json!({
                "name": self.manifest.name,
                "version": self.manifest.version,
                "capabilities": self.manifest.capabilities,
            }),
        )?;
        serde_json::from_value(value)
            .map_err(|error| PluginError::Protocol(format!("registration: {error}")))
    }

    /// Restart a crashed plugin process with bounded exponential backoff.
    ///
    /// # Errors
    ///
    /// Returns the last startup/registration error after three attempts.
    pub fn restart_with_backoff(&mut self) -> Result<(), PluginError> {
        let mut last_error = None;
        let mut delay = Duration::from_millis(50);
        for attempt in 1..=3 {
            let _ = self.child.kill();
            let _ = self.child.wait();
            match launch::prepare(
                &self.manifest,
                &self.executable,
                self.manifest_path
                    .parent()
                    .unwrap_or_else(|| Path::new(".")),
                &self.runtime_dir,
                &self.host_env,
            )
            .and_then(start_prepared)
            {
                Ok((child, stdin, lines, logs, report)) => {
                    self.child = child;
                    self.stdin = stdin;
                    self.lines = lines;
                    self.stderr_logs = logs;
                    self.launch_report = report;
                    match self.register().and_then(|registration| {
                        self.validate_registration(&registration)?;
                        Ok(registration)
                    }) {
                        Ok(registration) => {
                            self.registration = registration;
                            return Ok(());
                        }
                        Err(error) => last_error = Some(error),
                    }
                }
                Err(error) => last_error = Some(error),
            }
            if attempt < 3 {
                thread::sleep(delay);
                delay = delay.saturating_mul(2);
            }
        }
        Err(last_error
            .unwrap_or_else(|| PluginError::Protocol(String::from("plugin restart failed"))))
    }

    /// PID of the running plugin process.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    fn validate_registration(&self, registration: &PluginRegistration) -> Result<(), PluginError> {
        validate_registration(&self.manifest, registration)
    }

    /// The validated manifest.
    #[must_use]
    pub const fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// Resolved executable path.
    #[must_use]
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// Isolation/environment report for this plugin process.
    #[must_use]
    pub const fn launch_report(&self) -> &launch::LaunchReport {
        &self.launch_report
    }

    /// Recent redacted stderr log lines.
    #[must_use]
    pub fn logs(&self) -> Vec<String> {
        self.stderr_logs
            .lock()
            .map_or_else(|_| Vec::new(), |guard| guard.iter().cloned().collect())
    }

    /// The validated plugin registration.
    #[must_use]
    pub const fn registration(&self) -> &PluginRegistration {
        &self.registration
    }

    /// Call one runtime tool exposed by the plugin.
    ///
    /// # Errors
    ///
    /// Refuses unknown tools, missing capabilities, protocol failures and
    /// plugin errors.
    pub fn call_tool(&mut self, tool: &str, arguments: Value) -> Result<Value, PluginError> {
        if !self.manifest.allows("tool:register") {
            return Err(PluginError::CapabilityDenied(String::from("tool:register")));
        }
        if !self.registration.tools.iter().any(|item| item.name == tool) {
            return Err(PluginError::CapabilityDenied(format!(
                "unknown plugin tool `{tool}`"
            )));
        }
        let mut params = json!({"tool": tool});
        params["arguments"] = arguments;
        self.call("tool.call", params)
    }

    /// Ask a UI plugin for one validated pane scene.
    ///
    /// # Errors
    ///
    /// Refuses panes the plugin did not register or lacked capability for.
    pub fn pane_scene(&mut self, pane: &str) -> Result<Value, PluginError> {
        if !self.manifest.allows("ui:pane") {
            return Err(PluginError::CapabilityDenied(String::from("ui:pane")));
        }
        if !self.registration.panes.iter().any(|item| item.id == pane) {
            return Err(PluginError::CapabilityDenied(format!(
                "unknown plugin pane `{pane}`"
            )));
        }
        self.call("ui.pane", json!({"pane": pane}))
    }

    /// Invoke one registered keybinding action and validate its returned
    /// closed set of host effects.
    ///
    /// # Errors
    /// Refuses missing capability, unknown actions, timeouts, malformed
    /// effects and plugin errors.
    pub fn invoke_keybinding(
        &mut self,
        id: &str,
        context: Value,
    ) -> Result<Vec<HostEffect>, PluginError> {
        if !self.manifest.allows("ui:keys") {
            return Err(PluginError::CapabilityDenied(String::from("ui:keys")));
        }
        let canonical_id = canonical_action_id(id);
        let canonical_id = canonical_id.as_ref();
        if !self
            .registration
            .keybindings
            .iter()
            .any(|item| item.id == canonical_id)
        {
            return Err(PluginError::CapabilityDenied(format!(
                "unknown plugin keybinding `{id}`"
            )));
        }
        let mut params = json!({"id": canonical_id});
        params["context"] = context;
        let value = self.call("ui.action", params)?;
        let effects = value.get("effects").cloned().unwrap_or_else(|| json!([]));
        parse_host_effects(effects)
    }

    /// Invoke one registered plugin command and validate its host effects.
    ///
    /// # Errors
    ///
    /// Refuses missing command capability, unknown command ids, timeouts and
    /// malformed/unknown host effects.
    pub fn invoke_command(
        &mut self,
        id: &str,
        context: Value,
    ) -> Result<Vec<HostEffect>, PluginError> {
        if !self.manifest.allows("command:register") {
            return Err(PluginError::CapabilityDenied(String::from(
                "command:register",
            )));
        }
        let canonical_id = canonical_action_id(id);
        let canonical_id = canonical_id.as_ref();
        if !self
            .registration
            .commands
            .iter()
            .any(|command| command.id == canonical_id)
        {
            return Err(PluginError::CapabilityDenied(format!(
                "unknown plugin command `{id}`"
            )));
        }
        let mut params = json!({"id": canonical_id});
        params["context"] = context;
        let value = self.call("command.invoke", params)?;
        let effects = value.get("effects").cloned().unwrap_or_else(|| json!([]));
        parse_host_effects(effects)
    }

    /// Query or apply a UI plugin control document (styles, theme colours,
    /// key hints and panel controls).
    ///
    /// # Errors
    /// Refuses when the plugin lacks the `ui:control` capability or returns a
    /// protocol/remote error.
    pub fn ui_control(&mut self, action: Value) -> Result<Value, PluginError> {
        if !self.manifest.allows("ui:control") {
            return Err(PluginError::CapabilityDenied(String::from("ui:control")));
        }
        if !self.registration.controls.is_empty() {
            let mut params = json!({});
            params["action"] = action;
            let value = self.call("ui.control", params)?;
            return Ok(value);
        }
        Err(PluginError::CapabilityDenied(String::from(
            "plugin did not register any UI controls",
        )))
    }

    /// Deliver one observe-only hook event.
    ///
    /// # Errors
    ///
    /// Refuses when the plugin has no `hook:observe` capability.
    pub fn observe_hook(&mut self, event: &str, payload: Value) -> Result<Value, PluginError> {
        if !self.manifest.allows("hook:observe") {
            return Err(PluginError::CapabilityDenied(String::from("hook:observe")));
        }
        let mut params = json!({"event": event});
        params["payload"] = payload;
        self.call("hook.event", params)
    }

    /// Invoke one registered interceptor declaration on a non-security point.
    ///
    /// # Errors
    ///
    /// Refuses missing `interceptor:register` capability, unregistered
    /// declarations, protected/unknown points, malformed responses and
    /// plugin/timeout errors.
    pub fn invoke_interceptor(
        &mut self,
        interceptor_id: &str,
        point: &str,
        input: Value,
    ) -> Result<intercept::InterceptorResponse, PluginError> {
        if !self.manifest.allows("interceptor:register") {
            return Err(PluginError::CapabilityDenied(String::from(
                "interceptor:register",
            )));
        }
        intercept::validate_interception_point(point)?;
        if !self
            .registration
            .interceptors
            .iter()
            .any(|item| item.id == interceptor_id && item.point == point)
        {
            return Err(PluginError::CapabilityDenied(format!(
                "unknown plugin interceptor `{interceptor_id}` for `{point}`"
            )));
        }
        let mut params = json!({"id": interceptor_id, "point": point});
        params["input"] = input;
        let value = self.call("interceptor.invoke", params)?;
        intercept::parse_interceptor_response(point, value)
    }

    /// Send a line-delimited JSON-RPC request and wait for its result.
    ///
    /// # Errors
    ///
    /// Returns protocol, timeout or remote errors.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, PluginError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut request = json!({"jsonrpc": "2.0", "id": id, "method": method});
        request["params"] = params;
        let line = serde_json::to_string(&request)
            .map_err(|error| PluginError::Protocol(error.to_string()))?;
        writeln!(self.stdin, "{line}").map_err(PluginError::Io)?;
        self.stdin.flush().map_err(PluginError::Io)?;
        let timeout = Duration::from_millis(self.timeout_ms);
        loop {
            let line = self
                .lines
                .recv_timeout(timeout)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => PluginError::Timeout(self.timeout_ms),
                    mpsc::RecvTimeoutError::Disconnected => {
                        PluginError::Protocol(String::from("plugin closed stdout"))
                    }
                })?;
            let value: Value = serde_json::from_str(&line)
                .map_err(|error| PluginError::Protocol(format!("invalid plugin JSON: {error}")))?;
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("plugin error")
                    .to_owned();
                return Err(PluginError::Remote(message));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Ask the plugin to exit and reap it in place.
    pub fn shutdown_in_place(&mut self) {
        let _ = self.call("plugin.shutdown", json!({}));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Ask the plugin to exit and reap it.
    pub fn shutdown(mut self) {
        self.shutdown_in_place();
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A test helper: check a manifest without spawning it.
///
/// # Errors
///
/// Mirrors [`PluginManifest::load`].
pub fn validate_manifest(path: &Path) -> Result<PluginManifest, PluginError> {
    PluginManifest::load(path)
}

/// Test helper: the compile-time plugin manifest path.
#[must_use]
pub fn example_manifest_path() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plugins"))
        .join("../../plugins/replen-ui/plugin.toml")
}

#[cfg(test)]
mod tests {
    use super::{
        Catalog, Discovery, PluginError, PluginManifest, PluginScope, example_manifest_path,
    };
    use std::path::Path;

    #[test]
    fn missing_manifest_is_an_error() {
        assert!(PluginManifest::load(Path::new("/tmp/does-not-exist-replen.toml")).is_err());
    }

    #[test]
    fn missing_entry_is_refused() {
        let door = std::path::PathBuf::from("/tmp/opencode")
            .join(format!("replen-plugin-test-{}.toml", std::process::id()));
        std::fs::write(
            &door,
            "name=\"bad\"\nversion=\"0.1.0\"\nentry=\"missing-bin\"\n",
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
        let result = PluginManifest::load(&door);
        let _ = std::fs::remove_file(&door);
        assert!(matches!(result, Err(PluginError::Manifest(_))));
    }

    #[test]
    fn example_manifest_is_known() {
        assert!(example_manifest_path().ends_with("plugins/replen-ui/plugin.toml"));
    }

    #[test]
    fn host_effects_are_a_closed_set() {
        let parsed: Vec<super::HostEffect> = serde_json::from_value(serde_json::json!([
            {"type": "apply_theme", "theme": "rose-dusk"},
            {"type": "notify", "text": "hello"},
            {"type": "goal_action", "action": "set", "objective": "finish"}
        ]))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "known effects parse"));
        assert_eq!(parsed.len(), 3);
        assert!(
            serde_json::from_value::<Vec<super::HostEffect>>(
                serde_json::json!([{"type": "run_shell", "command": "rm -rf /"}])
            )
            .is_err(),
            "unknown effect is refused"
        );
        assert!(
            serde_json::from_value::<Vec<super::HostEffect>>(
                serde_json::json!([{"type": "notify", "text": "x", "extra": true}])
            )
            .is_err(),
            "unknown effect field is refused"
        );
    }

    #[test]
    fn discovery_prefers_workspace_then_parent_then_global_and_isolates_bad()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new("plugin-discovery")?;
        let outer = dir.path().join("outer");
        let root = outer.join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".replen");
        for (base, tag) in [
            (root.join(".replen/plugins"), "project"),
            (outer.join(".replen/plugins"), "parent"),
            (home.join(".replen/plugins"), "global"),
        ] {
            let plugin = base.join("demo");
            std::fs::create_dir_all(&plugin)?;
            let exe = plugin.join("run");
            std::fs::write(&exe, "#!/bin/sh\n")?;
            std::fs::write(
                plugin.join("plugin.toml"),
                format!(
                    "name = \"demo\"\nversion = \"0.1.0\"\nentry = \"run\"\nmanifest_version = 2\n[runtime]\ncapabilities = [\"tool:register\"]\n# {tag}\n"
                ),
            )?;
        }
        let broken = root.join(".replen/plugins/broken");
        std::fs::create_dir_all(&broken)?;
        std::fs::write(broken.join("plugin.toml"), "name = \"broken\"\n")?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        let demo = catalog.get("demo").ok_or("demo missing")?;
        assert_eq!(demo.scope(), PluginScope::Project);
        assert!(demo.path().starts_with(root.join(".replen")));
        assert_eq!(catalog.shadowed().len(), 2);
        assert_eq!(catalog.refused().len(), 1);
        Ok(())
    }

    #[test]
    fn plugin_targets_parse_validate_narrow_and_filter() -> Result<(), Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new("plugin-targets")?;
        let make = |name: &str,
                    targets: &str|
         -> Result<super::PluginManifest, Box<dyn std::error::Error>> {
            let plugin = dir.path().join(name);
            std::fs::create_dir_all(&plugin)?;
            std::fs::write(plugin.join("run"), "#!/bin/sh\n")?;
            let text =
                format!("name = \"{name}\"\nversion = \"0.1.0\"\nentry = \"run\"\n{targets}\n");
            std::fs::write(plugin.join("plugin.toml"), text)?;
            Ok(super::PluginManifest::load(&plugin.join("plugin.toml"))?)
        };
        let two = make(
            "two",
            "[ui.tui]\ncapabilities = [\"ui:pane\"]\n[ui.web]\ncapabilities = [\"ui:pane\"]",
        )?;
        assert!(two.targets_surface(super::PluginTarget::Tui));
        assert!(two.targets_surface(super::PluginTarget::Web));
        assert!(!two.targets_surface(super::PluginTarget::Gui));
        assert!(
            two.effective_targets(Some(&[super::PluginTarget::Tui]))
                .is_ok()
        );
        assert!(
            two.effective_targets(Some(&[super::PluginTarget::Gui]))
                .is_err()
        );
        assert!(two.effective_targets(Some(&[])).is_err());
        assert!(make("empty", "targets = []").is_err());
        assert!(make("dup", "targets = [\"tui\", \"tui\"]").is_err());
        assert!(make("bad", "targets = [\"cli\"]").is_err());
        assert!(make("badword", "targets = \"some\"").is_err());
        Ok(())
    }

    fn make_manifest(
        dir: &crate::replen_testkit::TempDir,
        name: &str,
        body: &str,
    ) -> Result<PluginManifest, PluginError> {
        let plugin = dir.path().join(name);
        std::fs::create_dir_all(&plugin)
            .map_err(|error| PluginError::Manifest(error.to_string()))?;
        std::fs::write(plugin.join("run"), "#!/bin/sh\n")
            .map_err(|error| PluginError::Manifest(error.to_string()))?;
        let text = format!("name = \"{name}\"\nversion = \"0.1.0\"\nentry = \"run\"\n{body}\n");
        std::fs::write(plugin.join("plugin.toml"), text)
            .map_err(|error| PluginError::Manifest(error.to_string()))?;
        PluginManifest::load(&plugin.join("plugin.toml"))
    }

    fn assert_manifest_valid(valid: &PluginManifest) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(valid.manifest_version, super::MANIFEST_VERSION);
        assert_eq!(
            valid.runtime_capabilities(),
            vec!["tool:register", "hook:observe"]
        );
        assert_eq!(
            valid.ui_capabilities(super::PluginTarget::Tui),
            vec!["ui:pane", "ui:control"]
        );
        assert_eq!(
            valid.ui_capabilities(super::PluginTarget::Web),
            vec!["ui:pane"]
        );
        assert_eq!(
            valid.ui_capabilities(super::PluginTarget::Gui),
            Vec::<String>::new()
        );
        assert_eq!(
            valid.ui_targets(),
            vec![super::PluginTarget::Tui, super::PluginTarget::Web]
        );
        assert!(valid.allows("tool:register"));
        assert!(valid.allows("ui:control"));
        assert!(!valid.allows("ui:keys"));
        assert_eq!(
            valid.declared_capabilities(),
            vec!["tool:register", "hook:observe", "ui:pane", "ui:control"]
        );
        let text =
            toml::to_string(valid).map_err(|error| PluginError::Manifest(error.to_string()))?;
        let parsed: PluginManifest =
            toml::from_str(&text).map_err(|error| PluginError::Manifest(error.to_string()))?;
        assert_eq!(&parsed, valid);
        parsed.validate()?;
        Ok(())
    }

    #[test]
    fn manifest_validates_parts_and_refuses_conflicts() -> Result<(), Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new("plugin-manifest")?;
        let valid = make_manifest(
            &dir,
            "valid",
            "manifest_version = 2\n\
             [runtime]\ncapabilities = [\"tool:register\", \"hook:observe\"]\n\
             [ui.tui]\ncapabilities = [\"ui:pane\", \"ui:control\"]\n\
             [ui.web]\ncapabilities = [\"ui:pane\"]\n",
        )?;
        assert_manifest_valid(&valid)?;

        let cases = [
            (
                "empty runtime",
                "manifest_version = 2\n[runtime]\ncapabilities = []",
                "must not be empty",
            ),
            (
                "unknown runtime",
                "manifest_version = 2\n[runtime]\ncapabilities = [\"tool:script\"]",
                "unknown runtime capability",
            ),
            (
                "unknown ui",
                "manifest_version = 2\n[ui.web]\ncapabilities = [\"ui:script\"]",
                "unknown ui capability",
            ),
            (
                "empty ui contribution",
                "manifest_version = 2\n[ui.web]\ncapabilities = []",
                "must not be empty",
            ),
            (
                "empty ui table",
                "manifest_version = 2\n[ui]",
                "at least one tui, web or gui surface",
            ),
            (
                "duplicate capability",
                "manifest_version = 2\n[runtime]\ncapabilities = [\"tool:register\", \"tool:register\"]",
                "duplicates capability",
            ),
            (
                "unknown part",
                "manifest_version = 2\n[desktop]\ncapabilities = [\"tool:register\"]",
                "unknown field",
            ),
            (
                "unknown surface",
                "manifest_version = 2\n[ui.cli]\ncapabilities = [\"ui:pane\"]",
                "unknown variant",
            ),
            (
                "no parts",
                "manifest_version = 2",
                "requires a [runtime] or [ui.<surface>] contribution",
            ),
            (
                "unsupported format",
                "manifest_version = 1\n[runtime]\ncapabilities = [\"tool:register\"]",
                "unsupported manifest_version",
            ),
            (
                "top-level capability conflict",
                "manifest_version = 2\ncapabilities = [\"ui:pane\"]\n[runtime]\ncapabilities = [\"tool:register\"]",
                "not a top-level capabilities list",
            ),
            (
                "top-level target conflict",
                "manifest_version = 2\ntargets = [\"tui\"]\n[runtime]\ncapabilities = [\"tool:register\"]",
                "not top-level targets",
            ),
            (
                "unsupported version",
                "manifest_version = 3\ncapabilities = [\"ui:pane\"]",
                "unsupported manifest_version",
            ),
        ];
        for (index, (label, body, needle)) in cases.into_iter().enumerate() {
            let result = make_manifest(&dir, &format!("bad-{index}"), body);
            let error = result.err().unwrap_or_else(|| panic!("{}", label));
            assert!(
                error.to_string().contains(needle),
                "{label}: expected '{needle}' in {error}"
            );
        }
        Ok(())
    }

    #[test]
    fn catalog_keeps_runtime_part_active_and_filters_ui_per_surface()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new("plugin-runtime-ui")?;
        let root = dir.path().join("repo");
        let plugins = root.join(".replen/plugins");
        let write_plugin = |name: &str, manifest: &str| -> Result<(), Box<dyn std::error::Error>> {
            let plugin = plugins.join(name);
            std::fs::create_dir_all(&plugin)?;
            std::fs::write(plugin.join("run"), "#!/bin/sh\n")?;
            std::fs::write(plugin.join("plugin.toml"), manifest)?;
            Ok(())
        };
        write_plugin(
            "multi",
            "name = \"multi\"\nversion = \"0.1.0\"\nentry = \"run\"\nmanifest_version = 2\n[runtime]\ncapabilities = [\"tool:register\"]\n[ui.web]\ncapabilities = [\"ui:pane\", \"ui:control\"]\n",
        )?;
        write_plugin(
            "server",
            "name = \"server\"\nversion = \"0.1.0\"\nentry = \"run\"\nmanifest_version = 2\n[runtime]\ncapabilities = [\"hook:observe\"]\n",
        )?;
        write_plugin(
            "panes",
            "name = \"panes\"\nversion = \"0.1.0\"\nentry = \"run\"\nmanifest_version = 2\n[ui.tui]\ncapabilities = [\"ui:pane\"]\n",
        )?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(
            &root,
            Some(&dir.path().join("home")),
            Some(&dir.path().join("xdg")),
        ));
        let overrides = std::collections::BTreeMap::new();
        let runtime: Vec<&str> = catalog
            .for_runtime(&overrides)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(runtime, vec!["multi", "server"]);
        let headless: Vec<&str> = catalog
            .for_headless()
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(headless, vec!["multi", "server"]);
        let tui: Vec<&str> = catalog
            .for_surface(super::PluginTarget::Tui, &overrides)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(tui, vec!["panes"]);
        let web: Vec<&str> = catalog
            .for_surface(super::PluginTarget::Web, &overrides)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(web, vec!["multi"]);
        let mut gui = catalog
            .for_surface(super::PluginTarget::Gui, &overrides)
            .into_iter()
            .map(super::DiscoveredPlugin::name);
        assert_eq!(gui.next(), None);

        let mut narrowed = std::collections::BTreeMap::new();
        narrowed.insert(
            String::from("multi"),
            super::PluginOverride {
                enabled: true,
                targets: Some(vec![super::PluginTarget::Web]),
            },
        );
        let web: Vec<&str> = catalog
            .for_surface(super::PluginTarget::Web, &narrowed)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(web, vec!["multi"]);
        let runtime: Vec<&str> = catalog
            .for_runtime(&narrowed)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(runtime, vec!["multi", "server"]);
        let disabled = super::PluginOverride {
            enabled: false,
            targets: None,
        };
        narrowed.insert(String::from("multi"), disabled);
        let runtime: Vec<&str> = catalog
            .for_runtime(&narrowed)
            .into_iter()
            .map(super::DiscoveredPlugin::name)
            .collect();
        assert_eq!(runtime, vec!["server"]);
        Ok(())
    }

    fn demo_command_manifest() -> super::PluginManifest {
        super::PluginManifest {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            description: String::new(),
            entry: String::from("run"),
            capabilities: Vec::new(),
            digest: None,
            targets: super::all_targets(),
            manifest_version: super::MANIFEST_VERSION,
            runtime: Some(super::RuntimePart {
                capabilities: vec![
                    String::from("command:register"),
                    String::from("hook:observe"),
                ],
            }),
            ui: Some(std::collections::BTreeMap::from([(
                super::PluginTarget::Tui,
                super::UiContribution {
                    capabilities: vec![String::from("ui:pane")],
                },
            )])),
            publisher: None,
            signature: None,
            env: Vec::new(),
            require_sandbox: false,
        }
    }

    fn demo_command_registration() -> super::PluginRegistration {
        super::PluginRegistration {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            tools: Vec::new(),
            panes: Vec::new(),
            blocks: Vec::new(),
            themes: Vec::new(),
            controls: Vec::new(),
            keybindings: Vec::new(),
            commands: vec![super::PluginCommand {
                id: String::from("demo.status"),
                title: String::from("Demo status"),
                description: String::from("Show demo status"),
                contexts: vec![String::from("global"), String::from("palette")],
                surfaces: vec![super::PluginTarget::Tui],
                palette: true,
                slash: Some(String::from("/status")),
                keys: vec![String::from("alt+s")],
            }],
            event_subscriptions: vec![super::PluginEventSubscription {
                topic: String::from("session.finished"),
                filters: std::collections::BTreeMap::from([(
                    String::from("status"),
                    String::from("complete"),
                )]),
                delivery: super::EventDelivery::Ordered,
            }],
            interceptors: Vec::new(),
        }
    }

    fn assert_command_registration_rejections(
        manifest: &super::PluginManifest,
        registration: &super::PluginRegistration,
    ) {
        let mut missing_command_cap = manifest.clone();
        missing_command_cap.runtime = Some(super::RuntimePart {
            capabilities: vec![String::from("hook:observe")],
        });
        assert!(matches!(
            super::validate_registration(&missing_command_cap, registration),
            Err(super::PluginError::CapabilityDenied(_))
        ));
        let mut missing_hook_cap = manifest.clone();
        missing_hook_cap.runtime = Some(super::RuntimePart {
            capabilities: vec![String::from("command:register")],
        });
        assert!(matches!(
            super::validate_registration(&missing_hook_cap, registration),
            Err(super::PluginError::CapabilityDenied(_))
        ));
        let mut bad_command = registration.clone();
        bad_command.commands[0].surfaces = vec![super::PluginTarget::Web];
        assert!(super::validate_registration(manifest, &bad_command).is_err());
        bad_command = registration.clone();
        bad_command.commands[0].contexts = vec![String::from("unknown")];
        assert!(super::validate_registration(manifest, &bad_command).is_err());
        bad_command = registration.clone();
        bad_command.commands[0].slash = Some(String::from("status"));
        assert!(super::validate_registration(manifest, &bad_command).is_err());
        bad_command = registration.clone();
        bad_command.commands.push(registration.commands[0].clone());
        assert!(super::validate_registration(manifest, &bad_command).is_err());
        let mut bad_event = registration.clone();
        bad_event.event_subscriptions[0].topic = String::from("unknown.topic");
        assert!(super::validate_registration(manifest, &bad_event).is_err());
        bad_event = registration.clone();
        bad_event
            .event_subscriptions
            .push(registration.event_subscriptions[0].clone());
        assert!(super::validate_registration(manifest, &bad_event).is_err());
    }

    #[test]
    fn commands_events_and_typed_host_effects_validate_atomically() {
        let manifest = demo_command_manifest();
        manifest
            .validate()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "valid manifest"));
        let registration = demo_command_registration();
        super::validate_registration(&manifest, &registration)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "valid registration"));
        assert_command_registration_rejections(&manifest, &registration);

        let valid = super::parse_host_effects(serde_json::json!([
            {"type": "dispatch_command", "command": "demo.status"},
            {"type": "new_session"},
            {"type": "select_session", "session": "sess_123"},
            {"type": "cancel"}
        ]))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "typed effects"));
        assert_eq!(valid.len(), 4);
        assert!(
            super::parse_host_effects(serde_json::json!([
                {"type": "dispatch_command", "command": ""}
            ]))
            .is_err()
        );
        assert!(
            super::parse_host_effects(serde_json::json!([
                {"type": "run_script", "path": "/tmp/x"}
            ]))
            .is_err()
        );
    }

    #[test]
    fn interceptor_declarations_enforce_capability_points_and_bounds() {
        let manifest = super::PluginManifest {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            description: String::new(),
            entry: String::from("run"),
            capabilities: Vec::new(),
            digest: None,
            targets: super::all_targets(),
            manifest_version: super::MANIFEST_VERSION,
            runtime: Some(super::RuntimePart {
                capabilities: vec![String::from("interceptor:register")],
            }),
            ui: None,
            publisher: None,
            signature: None,
            env: Vec::new(),
            require_sandbox: false,
        };
        let registration = super::PluginRegistration {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            tools: Vec::new(),
            panes: Vec::new(),
            blocks: Vec::new(),
            themes: Vec::new(),
            controls: Vec::new(),
            keybindings: Vec::new(),
            commands: Vec::new(),
            event_subscriptions: Vec::new(),
            interceptors: vec![super::InterceptorDeclaration {
                id: String::from("demo.naming"),
                point: String::from("session_naming"),
                priority: 10,
            }],
        };
        super::validate_registration(&manifest, &registration)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "valid interceptor"));
        assert_eq!(super::INTERCEPTION_POINTS.len(), 4);
        assert_eq!(super::PROTECTED_INTERCEPTION_POINTS.len(), 8);
        assert_eq!(
            super::intercept::failure_policy("prompt_augmentation"),
            super::FailurePolicy::FailClosed
        );
        assert_eq!(
            super::intercept::failure_policy("session_naming"),
            super::FailurePolicy::FailOpen
        );

        let mut no_cap = manifest.clone();
        no_cap.runtime = Some(super::RuntimePart {
            capabilities: Vec::new(),
        });
        assert!(matches!(
            super::validate_registration(&no_cap, &registration),
            Err(super::PluginError::CapabilityDenied(_))
        ));
        let mut protected = registration.clone();
        protected.interceptors[0].point = String::from("permissions.decide");
        assert!(matches!(
            super::validate_registration(&manifest, &protected),
            Err(super::PluginError::CapabilityDenied(_))
        ));
        let mut unknown = registration.clone();
        unknown.interceptors[0].point = String::from("unknown_point");
        assert!(matches!(
            super::validate_registration(&manifest, &unknown),
            Err(super::PluginError::Protocol(_))
        ));
        let mut duplicate = registration.clone();
        duplicate
            .interceptors
            .push(registration.interceptors[0].clone());
        assert!(matches!(
            super::validate_registration(&manifest, &duplicate),
            Err(super::PluginError::Protocol(_))
        ));
        let mut priority = registration.clone();
        priority.interceptors[0].priority = 1_001;
        assert!(matches!(
            super::validate_registration(&manifest, &priority),
            Err(super::PluginError::Protocol(_))
        ));
        let mut overflow = registration.clone();
        for index in 0..17 {
            overflow.interceptors.push(super::InterceptorDeclaration {
                id: format!("demo.extra{index}"),
                point: String::from("session_naming"),
                priority: 0,
            });
        }
        assert!(matches!(
            super::validate_registration(&manifest, &overflow),
            Err(super::PluginError::Protocol(_))
        ));
        let mut bad_id = registration;
        bad_id.interceptors[0].id = String::from("Bad ID");
        assert!(matches!(
            super::validate_registration(&manifest, &bad_id),
            Err(super::PluginError::Protocol(_))
        ));
    }

    #[test]
    fn manifest_need_omission_never_grants_a_registration_kind() {
        let manifest = super::PluginManifest {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            description: String::new(),
            entry: String::from("run"),
            capabilities: Vec::new(),
            digest: None,
            targets: super::all_targets(),
            manifest_version: super::MANIFEST_VERSION,
            runtime: None,
            ui: None,
            publisher: None,
            signature: None,
            env: Vec::new(),
            require_sandbox: false,
        };
        let registration = super::PluginRegistration {
            name: String::from("demo"),
            version: String::from("0.1.0"),
            tools: vec![super::ToolDescriptor {
                name: String::from("echo"),
                description: String::from("echo"),
            }],
            panes: vec![super::PaneDescriptor {
                id: String::from("pane"),
                title: String::from("Pane"),
            }],
            blocks: vec![super::BlockDescriptor {
                kind: String::from("card"),
                fallback: String::new(),
            }],
            themes: vec![serde_json::json!({"name": "x"})],
            controls: vec![super::ControlDescriptor {
                id: String::from("control"),
                label: String::from("Control"),
            }],
            keybindings: vec![super::PluginKeybinding {
                id: String::from("demo.run"),
                label: String::from("Run"),
                keys: vec![String::from("alt+r")],
                context: None,
            }],
            commands: Vec::new(),
            event_subscriptions: Vec::new(),
            interceptors: Vec::new(),
        };
        let error = super::validate_registration(&manifest, &registration)
            .err()
            .unwrap_or_else(|| panic!("omitted manifest needs must refuse registration"));
        assert!(matches!(error, super::PluginError::CapabilityDenied(_)));
        // Declaring exactly one need admits only that registration kind.
        let mut one = manifest;
        one.runtime = Some(super::RuntimePart {
            capabilities: vec![String::from("tool:register")],
        });
        let tools_only = super::PluginRegistration {
            tools: registration.tools.clone(),
            panes: Vec::new(),
            blocks: Vec::new(),
            themes: Vec::new(),
            controls: Vec::new(),
            keybindings: Vec::new(),
            ..registration.clone()
        };
        assert!(super::validate_registration(&one, &tools_only).is_ok());
        assert!(
            super::validate_registration(&one, &registration).is_err(),
            "a tool capability must not admit panes or keybindings"
        );
    }
}
