//! Daemon-owned plugin runtime: lifecycle status, projections and KV.
//!
//! The runtime owns every plugin host process for one workspace, caches
//! last-good UI contributions, stores bounded per-plugin KV data under the
//! workspace state root and emits revisioned read-only projections for client
//! snapshots. Render/client paths read cached projections; only explicit
//! action or tool calls lock and talk to a plugin process.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::build_cache::{BuildOutcome, BuildPolicy, PluginBuildCache, build_source_plugin};
use crate::kv::PluginKvStore;
use crate::{
    Discovery, HostEffect, PluginError, PluginHost, PluginKeybinding, PluginManifest,
    PluginOverride, PluginScope, PluginTarget,
};

/// Maximum plugins included in one projection snapshot.
pub const MAX_PROJECTION_PLUGINS: usize = 32;
/// Maximum serialized bytes of the projection snapshot.
pub const MAX_PROJECTION_BYTES: usize = 65_536;
/// Maximum text bytes for one projected diagnostic/error field.
pub const MAX_PROJECTION_TEXT: usize = 512;

/// Lifecycle state of one managed plugin process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginStatus {
    /// Process is running and its registration is valid.
    Running,
    /// Process failed and is being restarted/recovered.
    Restarting,
    /// Process is not running after a failure.
    Failed,
    /// Manifest or registration requested an undeclared capability.
    CapabilityDenied,
}

impl PluginStatus {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
            Self::CapabilityDenied => "capability_denied",
        }
    }
}

/// Read-only runtime metrics included in snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeMetricsSnapshot {
    /// Total plugin RPC attempts through the runtime.
    pub rpc_calls: u64,
    /// Total restart attempts or successful restarts.
    pub restarts: u64,
    /// Total timeout failures.
    pub timeouts: u64,
    /// Total plugin call failures (protocol/io/remote/timeout).
    pub failures: u64,
}

#[derive(Debug, Default)]
struct RuntimeCounters {
    rpc_calls: AtomicU64,
    restarts: AtomicU64,
    timeouts: AtomicU64,
    failures: AtomicU64,
}

impl RuntimeCounters {
    fn snapshot(&self) -> RuntimeMetricsSnapshot {
        RuntimeMetricsSnapshot {
            rpc_calls: self.rpc_calls.load(Ordering::Relaxed),
            restarts: self.restarts.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
        }
    }
}

/// Cached surface contribution read without locking any plugin process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfacePlugin {
    /// Plugin name.
    pub name: String,
    /// Last-good pane scene, when declared.
    pub pane: Option<Value>,
    /// Last-good control document, when declared.
    pub control: Option<Value>,
    /// Registered keybindings for the surface.
    pub keybindings: Vec<PluginKeybinding>,
}

struct PluginEntry {
    name: String,
    manifest: PluginManifest,
    ui_targets: Vec<PluginTarget>,
    host: Option<Arc<Mutex<PluginHost>>>,
    pane: Option<Value>,
    control: Option<Value>,
    keybindings: Vec<PluginKeybinding>,
    status: PluginStatus,
    restarts: u32,
    rpc_calls: u64,
    failures: u64,
    last_error: Option<String>,
    control_revision: u64,
}

impl PluginEntry {
    fn projection(&self) -> Value {
        json!({
            "name": self.name,
            "status": self.status.as_str(),
            "restarts": self.restarts,
            "rpc_calls": self.rpc_calls,
            "failures": self.failures,
            "last_error": self.last_error.as_deref().map(bound_text),
            "runtime_capabilities": self.manifest.runtime_capabilities(),
            "ui_targets": self.ui_targets.iter().map(|target| target.as_str()).collect::<Vec<_>>(),
            "control_revision": self.control_revision,
            "pane_available": self.pane.is_some(),
            "control_available": self.control.is_some(),
            "keybindings": self.keybindings.len(),
        })
    }
}

/// Workspace runtime owning plugin processes, KV storage and projections.
pub struct PluginRuntime {
    workspace: PathBuf,
    state_root: PathBuf,
    timeout_ms: u64,
    trust_path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, PluginEntry>>,
    kv: PluginKvStore,
    revision: AtomicU64,
    counters: RuntimeCounters,
}

impl std::fmt::Debug for PluginRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginRuntime")
            .field("workspace", &self.workspace)
            .field("state_root", &self.state_root)
            .field("timeout_ms", &self.timeout_ms)
            .field("revision", &self.revision.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl PluginRuntime {
    /// Load every enabled plugin for a workspace with default timeout/state.
    #[must_use]
    pub fn load(workspace: &Path) -> Self {
        Self::load_with_options(workspace, None, 5_000, None)
    }

    /// Load with an explicit state root, timeout and optional trust record.
    #[must_use]
    pub fn load_with_options(
        workspace: &Path,
        state_root: Option<&Path>,
        timeout_ms: u64,
        trust_path: Option<&Path>,
    ) -> Self {
        let state_root = state_root.map_or_else(
            || workspace.join(".automata").join("state"),
            Path::to_path_buf,
        );
        let runtime = Self {
            workspace: workspace.to_path_buf(),
            state_root: state_root.clone(),
            timeout_ms,
            trust_path: trust_path.map(Path::to_path_buf),
            entries: Mutex::new(BTreeMap::new()),
            kv: PluginKvStore::new(state_root.join("plugins").join("kv")),
            revision: AtomicU64::new(0),
            counters: RuntimeCounters::default(),
        };
        runtime.reload();
        runtime
    }

    /// Root directory for the plugin KV store.
    #[must_use]
    pub fn state_root(&self) -> &Path {
        &self.state_root
    }

    /// Durable KV store shared by all plugins in this workspace.
    #[must_use]
    pub fn kv(&self) -> &PluginKvStore {
        &self.kv
    }

    /// Monotonic projection revision, bumped on lifecycle/cache/KV changes.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Runtime call/restart metrics snapshot.
    #[must_use]
    pub fn metrics(&self) -> RuntimeMetricsSnapshot {
        self.counters.snapshot()
    }

    /// Bounded read-only projection for client snapshots and events.
    #[must_use]
    pub fn projection_json(&self) -> Value {
        let revision = self.revision();
        let plugins = {
            let entries = lock(&self.entries);
            entries
                .values()
                .take(MAX_PROJECTION_PLUGINS)
                .map(PluginEntry::projection)
                .collect::<Vec<_>>()
        };
        let value = json!({
            "revision": revision,
            "metrics": self.counters.snapshot(),
            "plugins": plugins,
        });
        let encoded = serde_json::to_string(&value).unwrap_or_default();
        if encoded.len() <= MAX_PROJECTION_BYTES {
            value
        } else {
            json!({
                "revision": revision,
                "truncated": true,
                "metrics": self.counters.snapshot(),
                "plugins": [],
            })
        }
    }

    /// Cached plugin contributions for one surface without locking processes.
    #[must_use]
    pub fn surface_plugins(&self, surface: PluginTarget) -> Vec<SurfacePlugin> {
        let entries = lock(&self.entries);
        let mut active: Vec<&PluginEntry> = entries
            .values()
            .filter(|entry| entry.ui_targets.contains(&surface))
            .collect();
        active.sort_by_key(|entry| entry.name != "ui-panels");
        let result = active
            .into_iter()
            .map(|entry| SurfacePlugin {
                name: entry.name.clone(),
                pane: entry.pane.clone(),
                control: entry.control.clone(),
                keybindings: entry.keybindings.clone(),
            })
            .collect();
        drop(entries);
        result
    }

    /// Host for one plugin by name regardless of UI surface.
    #[must_use]
    pub fn host_named(&self, name: &str) -> Option<Arc<Mutex<PluginHost>>> {
        lock(&self.entries)
            .get(name)
            .and_then(|entry| entry.host.as_ref().map(Arc::clone))
    }

    /// Host for one plugin when it contributes UI to a surface.
    #[must_use]
    pub fn host_named_on(
        &self,
        name: &str,
        surface: PluginTarget,
    ) -> Option<Arc<Mutex<PluginHost>>> {
        let entries = lock(&self.entries);
        let entry = entries.get(name)?;
        let host = entry
            .ui_targets
            .contains(&surface)
            .then(|| entry.host.as_ref().map(Arc::clone))
            .flatten();
        drop(entries);
        host
    }

    /// First UI plugin host applicable to a surface (preferring ui-panels).
    #[must_use]
    pub fn host_on(&self, surface: PluginTarget) -> Option<Arc<Mutex<PluginHost>>> {
        let entries = lock(&self.entries);
        let preferred = entries
            .get("ui-panels")
            .filter(|entry| entry.ui_targets.contains(&surface))
            .and_then(|entry| entry.host.as_ref());
        let host = preferred
            .or_else(|| {
                entries
                    .values()
                    .find(|entry| entry.ui_targets.contains(&surface))
                    .and_then(|entry| entry.host.as_ref())
            })
            .map(Arc::clone);
        drop(entries);
        host
    }

    /// Write a KV value and bump the projection revision.
    ///
    /// # Errors
    ///
    /// Refuses unknown plugins and delegates bounds/atomic-write errors.
    pub fn kv_write(&self, plugin: &str, key: &str, value: &Value) -> Result<(), PluginError> {
        if !lock(&self.entries).contains_key(plugin) {
            return Err(PluginError::Storage(format!(
                "unknown plugin namespace `{plugin}`"
            )));
        }
        self.kv.write(plugin, key, value)?;
        self.bump_revision();
        Ok(())
    }

    /// Read one KV value from a known plugin namespace.
    ///
    /// # Errors
    ///
    /// Refuses unknown plugins and invalid names/stored data.
    pub fn kv_read(&self, plugin: &str, key: &str) -> Result<Option<Value>, PluginError> {
        if !lock(&self.entries).contains_key(plugin) {
            return Err(PluginError::Storage(format!(
                "unknown plugin namespace `{plugin}`"
            )));
        }
        self.kv.read(plugin, key)
    }

    /// Delete one KV value and bump the projection revision when present.
    ///
    /// # Errors
    ///
    /// Refuses unknown plugins and filesystem errors.
    pub fn kv_delete(&self, plugin: &str, key: &str) -> Result<(), PluginError> {
        if !lock(&self.entries).contains_key(plugin) {
            return Err(PluginError::Storage(format!(
                "unknown plugin namespace `{plugin}`"
            )));
        }
        let before = self.kv.read(plugin, key)?;
        self.kv.delete(plugin, key)?;
        if before.is_some() {
            self.bump_revision();
        }
        Ok(())
    }

    fn bump_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Reload discovery from disk, preserving last-good contributions for
    /// plugins that fail to load or restart.
    #[expect(
        clippy::too_many_lines,
        reason = "plugin discovery, trust checks, build resolution and last-good preservation stay in one atomic reload pass"
    )]
    pub fn reload(&self) {
        let mut old = std::mem::take(&mut *lock(&self.entries));
        let mut next = BTreeMap::new();
        let config = RuntimeConfig::discover(&self.workspace);
        let cache = PluginBuildCache::new(config.cache_root);
        let trust_path = self
            .trust_path
            .clone()
            .or_else(automata_config::default_trust_path);
        let trust_gate = trust_path
            .as_ref()
            .and_then(|path| automata_config::TrustGate::new(&self.workspace, path).ok());
        let discovery = Discovery::for_workspace(&self.workspace);
        let mut seen = std::collections::BTreeSet::new();
        for (scope, root) in discovery.roots() {
            if !root.is_dir() {
                continue;
            }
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
                let manifest_path = directory.join("plugin.toml");
                if !manifest_path.is_file() {
                    continue;
                }
                let manifest = match PluginManifest::load_source(&manifest_path) {
                    Ok(manifest) => manifest,
                    Err(error) => {
                        record_failure(
                            &mut next,
                            &mut old,
                            &directory_name,
                            None,
                            Vec::new(),
                            &error,
                        );
                        continue;
                    }
                };
                if manifest.name != directory_name || !seen.insert(manifest.name.clone()) {
                    continue;
                }
                let name = manifest.name.clone();
                if let Some(over) = config.overrides.get(&name)
                    && !over.enabled
                {
                    old.remove(&name);
                    continue;
                }
                let ui_targets = config
                    .overrides
                    .get(&name)
                    .and_then(|over| over.targets.as_ref())
                    .map_or_else(
                        || manifest.ui_targets(),
                        |narrow| manifest.effective_targets(Some(narrow)).unwrap_or_default(),
                    );
                if ui_targets.is_empty() && manifest.runtime_capabilities().is_empty() {
                    continue;
                }
                let policy = config
                    .policies
                    .get(&name)
                    .copied()
                    .unwrap_or(BuildPolicy::Auto);
                let outcome = match build_source_plugin(&directory, &cache, policy) {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        record_failure(
                            &mut next,
                            &mut old,
                            &name,
                            Some(manifest),
                            ui_targets,
                            &error,
                        );
                        continue;
                    }
                };
                let needs_trust = !matches!(outcome, BuildOutcome::Prebuilt(_))
                    || Path::new(&manifest.entry).is_absolute();
                if needs_trust
                    && matches!(
                        scope,
                        PluginScope::Project | PluginScope::Ancestor | PluginScope::Custom
                    )
                {
                    let accepted = trust_gate.as_ref().is_some_and(|gate| {
                        fs::read(&manifest_path)
                            .ok()
                            .and_then(|bytes| {
                                gate.artifact_for_file(
                                    automata_config::ArtifactKind::Plugin,
                                    &manifest.name,
                                    &manifest_path,
                                    &bytes,
                                )
                                .ok()
                            })
                            .is_some_and(|artifact| {
                                gate.check(&artifact) == automata_config::Verdict::Accepted
                            })
                    });
                    if !accepted {
                        record_failure(
                            &mut next,
                            &mut old,
                            &name,
                            Some(manifest),
                            ui_targets,
                            &PluginError::CapabilityDenied(String::from(
                                "plugin source requires an accepted trust pin",
                            )),
                        );
                        continue;
                    }
                }
                let mut host = match PluginHost::spawn_with_executable(
                    &manifest_path,
                    outcome.executable(),
                    self.timeout_ms,
                ) {
                    Ok(host) => host,
                    Err(error) => {
                        record_failure(
                            &mut next,
                            &mut old,
                            &name,
                            Some(manifest),
                            ui_targets,
                            &error,
                        );
                        continue;
                    }
                };
                let control = host.ui_control(json!({"type": "describe"})).ok();
                let pane = if manifest.name == "ui-panels" {
                    host.pane_scene("ui-panels").ok()
                } else {
                    None
                };
                let keybindings = host.registration().keybindings.clone();
                old.remove(&name);
                next.insert(
                    name.clone(),
                    PluginEntry {
                        name,
                        manifest,
                        ui_targets,
                        host: Some(Arc::new(Mutex::new(host))),
                        pane,
                        control: control.clone(),
                        keybindings,
                        status: PluginStatus::Running,
                        restarts: 0,
                        rpc_calls: 0,
                        failures: 0,
                        last_error: None,
                        control_revision: u64::from(control.is_some()),
                    },
                );
            }
        }
        for (name, mut previous) in old {
            previous.status = PluginStatus::Failed;
            previous.last_error = Some(String::from("plugin unavailable during reload"));
            next.insert(name, previous);
        }
        *lock(&self.entries) = next;
        self.bump_revision();
    }

    /// Call one runtime tool through the plugin host with failure recovery.
    ///
    /// # Errors
    ///
    /// Returns the plugin/tool error after recording metrics and attempting
    /// restart with backoff when the host fails.
    pub fn call_tool(
        &self,
        plugin: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, PluginError> {
        let host = self
            .host_named(plugin)
            .ok_or_else(|| PluginError::CapabilityDenied(format!("unknown plugin `{plugin}`")))?;
        self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
        let result = {
            let mut guard = lock(&host);
            guard.call_tool(tool, arguments)
        };
        match result {
            Ok(value) => {
                self.record_rpc_success(plugin);
                Ok(value)
            }
            Err(error) => {
                self.handle_call_failure(plugin, &host, &error);
                Err(error)
            }
        }
    }

    /// Send a UI control action to a plugin contributing to a surface.
    ///
    /// # Errors
    ///
    /// Refuses surfaces without a UI contribution and returns plugin errors
    /// after recording metrics/restart status.
    pub fn ui_control(
        &self,
        plugin: &str,
        surface: PluginTarget,
        request: Value,
    ) -> Result<Value, PluginError> {
        let host = self.host_named_on(plugin, surface).ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no UI contribution on {}",
                surface.as_str()
            ))
        })?;
        self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
        let result = {
            let mut guard = lock(&host);
            guard.ui_control(request)
        };
        match result {
            Ok(value) => {
                {
                    let mut entries = lock(&self.entries);
                    if let Some(entry) = entries.get_mut(plugin) {
                        entry.control = Some(value.clone());
                        entry.control_revision = entry.control_revision.saturating_add(1);
                    }
                }
                self.record_rpc_success(plugin);
                self.bump_revision();
                Ok(value)
            }
            Err(error) => {
                self.handle_call_failure(plugin, &host, &error);
                Err(error)
            }
        }
    }

    /// Invoke one registered keybinding action with failure recovery.
    ///
    /// # Errors
    ///
    /// Refuses surfaces without a UI contribution and returns plugin errors
    /// after recording metrics/restart status.
    pub fn invoke_keybinding(
        &self,
        plugin: &str,
        surface: PluginTarget,
        id: &str,
        context: Value,
    ) -> Result<Vec<HostEffect>, PluginError> {
        let host = self.host_named_on(plugin, surface).ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no UI contribution on {}",
                surface.as_str()
            ))
        })?;
        self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
        let result = {
            let mut guard = lock(&host);
            guard.invoke_keybinding(id, context)
        };
        match result {
            Ok(effects) => {
                self.record_rpc_success(plugin);
                self.bump_revision();
                Ok(effects)
            }
            Err(error) => {
                self.handle_call_failure(plugin, &host, &error);
                Err(error)
            }
        }
    }

    /// Resolve the plugin name that owns UI controls for a surface.
    #[must_use]
    pub fn control_target_on(
        &self,
        surface: PluginTarget,
        requested: Option<&str>,
    ) -> Option<String> {
        let entries = lock(&self.entries);
        if let Some(name) = requested
            && entries
                .get(name)
                .is_some_and(|entry| entry.ui_targets.contains(&surface))
        {
            return Some(name.to_owned());
        }
        entries
            .get("ui-panels")
            .filter(|entry| entry.ui_targets.contains(&surface))
            .map(|entry| entry.name.clone())
            .or_else(|| {
                entries
                    .values()
                    .find(|entry| entry.ui_targets.contains(&surface))
                    .map(|entry| entry.name.clone())
            })
    }

    /// Invoke a keybinding action on the first surface plugin that registered it.
    ///
    /// # Errors
    ///
    /// Returns capability/protocol errors from the selected plugin.
    pub fn invoke_keybinding_any(
        &self,
        surface: PluginTarget,
        id: &str,
        context: Value,
    ) -> Result<(String, Vec<HostEffect>), PluginError> {
        let name = {
            let entries = lock(&self.entries);
            entries
                .values()
                .find(|entry| {
                    entry.ui_targets.contains(&surface)
                        && entry.keybindings.iter().any(|binding| binding.id == id)
                })
                .map(|entry| entry.name.clone())
        }
        .ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "no UI plugin with keybinding `{id}` is loaded for {}",
                surface.as_str()
            ))
        })?;
        let effects = self.invoke_keybinding(&name, surface, id, context)?;
        Ok((name, effects))
    }

    /// First loaded plugin host, for diagnostics and compatibility accessors.
    #[must_use]
    pub fn first_host(&self) -> Option<Arc<Mutex<PluginHost>>> {
        lock(&self.entries)
            .values()
            .find_map(|entry| entry.host.as_ref().map(Arc::clone))
    }

    /// Send a control action without replacing the cached projection document.
    ///
    /// Used for context-specific dynamic panels (todo/goal snapshots) that are
    /// cached by their caller and should not overwrite last-good UI state.
    ///
    /// # Errors
    ///
    /// Refuses surfaces without a UI contribution and returns plugin errors.
    pub fn ui_control_transient(
        &self,
        plugin: &str,
        surface: PluginTarget,
        request: Value,
    ) -> Result<Value, PluginError> {
        let host = self.host_named_on(plugin, surface).ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no UI contribution on {}",
                surface.as_str()
            ))
        })?;
        self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
        let result = {
            let mut guard = lock(&host);
            guard.ui_control(request)
        };
        match result {
            Ok(value) => {
                self.record_rpc_success(plugin);
                Ok(value)
            }
            Err(error) => {
                self.handle_call_failure(plugin, &host, &error);
                Err(error)
            }
        }
    }

    fn record_rpc_success(&self, plugin: &str) {
        let mut entries = lock(&self.entries);
        if let Some(entry) = entries.get_mut(plugin) {
            entry.rpc_calls = entry.rpc_calls.saturating_add(1);
        }
    }

    fn handle_call_failure(
        &self,
        plugin: &str,
        host: &Arc<Mutex<PluginHost>>,
        error: &PluginError,
    ) {
        self.counters.failures.fetch_add(1, Ordering::Relaxed);
        if matches!(error, PluginError::Timeout(_)) {
            self.counters.timeouts.fetch_add(1, Ordering::Relaxed);
        }
        let capability_denied = matches!(error, PluginError::CapabilityDenied(_));
        {
            let mut entries = lock(&self.entries);
            if let Some(entry) = entries.get_mut(plugin) {
                entry.rpc_calls = entry.rpc_calls.saturating_add(1);
                entry.failures = entry.failures.saturating_add(1);
                entry.last_error = Some(error.to_string());
                entry.status = if capability_denied {
                    PluginStatus::CapabilityDenied
                } else {
                    PluginStatus::Restarting
                };
            }
        }
        if capability_denied {
            self.bump_revision();
            return;
        }
        self.counters.restarts.fetch_add(1, Ordering::Relaxed);
        let restart = {
            let mut guard = lock(host);
            guard.restart_with_backoff()
        };
        match restart {
            Ok(()) => {
                let (control, pane, keybindings) = {
                    let mut guard = lock(host);
                    let control = guard.ui_control(json!({"type": "describe"})).ok();
                    let pane = if guard.manifest().name == "ui-panels" {
                        guard.pane_scene("ui-panels").ok()
                    } else {
                        None
                    };
                    let keybindings = guard.registration().keybindings.clone();
                    drop(guard);
                    (control, pane, keybindings)
                };
                let mut entries = lock(&self.entries);
                if let Some(entry) = entries.get_mut(plugin) {
                    entry.status = PluginStatus::Running;
                    entry.restarts = entry.restarts.saturating_add(1);
                    entry.last_error = None;
                    if let Some(control) = control {
                        entry.control = Some(control);
                        entry.control_revision = entry.control_revision.saturating_add(1);
                    }
                    if let Some(pane) = pane {
                        entry.pane = Some(pane);
                    }
                    entry.keybindings = keybindings;
                }
            }
            Err(restart_error) => {
                let mut entries = lock(&self.entries);
                if let Some(entry) = entries.get_mut(plugin) {
                    entry.status = PluginStatus::Failed;
                    entry.last_error = Some(restart_error.to_string());
                }
            }
        }
        self.bump_revision();
    }
}

struct RuntimeConfig {
    overrides: BTreeMap<String, PluginOverride>,
    policies: BTreeMap<String, BuildPolicy>,
    cache_root: PathBuf,
}

impl RuntimeConfig {
    fn discover(workspace: &Path) -> Self {
        let layers = automata_config::Layers::discover(workspace, None);
        let resolved = automata_config::resolve(&layers).ok();
        let mut overrides = BTreeMap::new();
        let mut policies = BTreeMap::new();
        if let Some(resolved) = &resolved {
            for (name, settings) in &resolved.config().extensions.plugins {
                overrides.insert(
                    name.clone(),
                    PluginOverride {
                        enabled: settings.enabled,
                        targets: settings.targets.clone(),
                    },
                );
                let policy = match settings.build {
                    automata_config::PluginBuildPolicy::Auto => BuildPolicy::Auto,
                    automata_config::PluginBuildPolicy::Always => BuildPolicy::Always,
                    automata_config::PluginBuildPolicy::Never => BuildPolicy::Never,
                };
                policies.insert(name.clone(), policy);
            }
        }
        let cache_root = std::env::var_os("AUTOMATA_CACHE_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                resolved.as_ref().and_then(|resolved| {
                    let home = std::env::var_os("HOME").map(PathBuf::from);
                    automata_config::expand_tilde(
                        Path::new(&resolved.config().workspace.cache_dir),
                        home.as_deref(),
                    )
                })
            })
            .unwrap_or_else(|| workspace.join(".automata").join("cache"));
        Self {
            overrides,
            policies,
            cache_root: cache_root.join("plugins"),
        }
    }
}

fn record_failure(
    next: &mut BTreeMap<String, PluginEntry>,
    old: &mut BTreeMap<String, PluginEntry>,
    name: &str,
    manifest: Option<PluginManifest>,
    ui_targets: Vec<PluginTarget>,
    error: &PluginError,
) {
    let status = if matches!(error, PluginError::CapabilityDenied(_)) {
        PluginStatus::CapabilityDenied
    } else {
        PluginStatus::Failed
    };
    if let Some(mut previous) = old.remove(name) {
        previous.status = status;
        previous.last_error = Some(error.to_string());
        next.insert(name.to_owned(), previous);
    } else if let Some(manifest) = manifest {
        next.insert(
            name.to_owned(),
            PluginEntry {
                name: name.to_owned(),
                manifest,
                ui_targets,
                host: None,
                pane: None,
                control: None,
                keybindings: Vec::new(),
                status,
                restarts: 0,
                rpc_calls: 0,
                failures: 0,
                last_error: Some(error.to_string()),
                control_revision: 0,
            },
        );
    }
}

fn bound_text(text: &str) -> String {
    if text.len() <= MAX_PROJECTION_TEXT {
        return text.to_owned();
    }
    let mut end = MAX_PROJECTION_TEXT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
