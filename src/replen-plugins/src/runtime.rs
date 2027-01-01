// SPDX-License-Identifier: MIT OR Apache-2.0
//! Daemon-owned plugin runtime: lifecycle status, projections and KV.
//!
//! The runtime owns every plugin host process for one workspace, caches
//! last-good UI contributions, stores bounded per-plugin KV data under the
//! workspace state root and emits revisioned read-only projections for client
//! snapshots. Render/client paths read cached projections; only explicit
//! action or tool calls lock and talk to a plugin process.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::replen_plugins::build_cache::{
    BuildOutcome, BuildPolicy, PluginBuildCache, build_source_plugin,
};
use crate::replen_plugins::intercept::{
    self, FailurePolicy, InterceptorDeclaration, InterceptorMetrics, InterceptorResponse,
    InterceptorRun,
};
use crate::replen_plugins::kv::PluginKvStore;
use crate::replen_plugins::{
    Discovery, EVENT_TOPICS, HostEffect, PluginCommand, PluginError, PluginEventSubscription,
    PluginHost, PluginKeybinding, PluginManifest, PluginOverride, PluginScope, PluginTarget,
    launch, security,
};

/// Maximum plugins included in one projection snapshot.
pub const MAX_PROJECTION_PLUGINS: usize = 32;
/// Maximum serialized bytes of the projection snapshot.
pub const MAX_PROJECTION_BYTES: usize = 65_536;
/// Maximum text bytes for one projected diagnostic/error field.
pub const MAX_PROJECTION_TEXT: usize = 512;
/// Maximum in-flight asynchronous plugin event dispatches.
pub const MAX_EVENTS_IN_FLIGHT: usize = 16;
/// Maximum retained audit records exposed through the runtime.
pub const MAX_AUDIT_RECORDS: usize = 64;
/// Maximum retained event replay records.
pub const MAX_EVENT_REPLAY: usize = 64;
/// Maximum serialized event payload bytes.
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 16_384;

/// One bounded audit record without payload/secret content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub sequence: u64,
    pub kind: String,
    pub plugin: Option<String>,
    pub action: String,
    pub decision: String,
}

/// One per-plugin event delivery result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDeliveryResult {
    pub plugin: String,
    pub event: String,
    pub decision: String,
}

/// Completed event dispatch summary retained for replay cursors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDispatchResult {
    pub sequence: u64,
    pub event: String,
    pub deliveries: Vec<EventDeliveryResult>,
    pub cancelled: bool,
}

/// Owning handle for one asynchronous event dispatch.
pub struct EventDispatch {
    sequence: u64,
    cancelled: Arc<AtomicBool>,
    join: Option<JoinHandle<EventDispatchResult>>,
}

impl std::fmt::Debug for EventDispatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventDispatch")
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

struct InFlightGuard(Arc<AtomicUsize>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl EventDispatch {
    /// Monotonic event sequence assigned at enqueue time.
    #[must_use]
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Request cancellation before remaining deliveries start.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Wait for the bounded delivery to finish and return its result.
    #[must_use]
    pub fn wait(mut self) -> EventDispatchResult {
        self.join.take().map_or_else(
            || EventDispatchResult {
                sequence: self.sequence,
                event: String::new(),
                deliveries: Vec::new(),
                cancelled: true,
            },
            |join| {
                join.join().unwrap_or_else(|_| EventDispatchResult {
                    sequence: self.sequence,
                    event: String::new(),
                    deliveries: Vec::new(),
                    cancelled: true,
                })
            },
        )
    }
}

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

/// One staged plugin reload failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginReloadFailure {
    /// Plugin name.
    pub plugin: String,
    /// Generation attempted.
    pub generation: u64,
    /// Failure cause.
    pub cause: String,
    /// Whether the previous plugin entry stayed callable.
    pub kept_old: bool,
}

/// Outcome of one staged plugin reload pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginReloadReport {
    /// Generation number applied to staged plugins.
    pub generation: u64,
    /// Plugins that staged, health-checked and swapped.
    pub reloaded: Vec<String>,
    /// Plugins whose inputs matched the running instance.
    pub unchanged: Vec<String>,
    /// Staged plugin failures, with old entries kept when available.
    pub failed: Vec<PluginReloadFailure>,
    /// Plugins skipped by the crash-loop backoff window.
    pub skipped_backoff: Vec<String>,
}

/// Drain outcome for one retired plugin process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDrainRecord {
    /// Plugin name.
    pub plugin: String,
    /// Generation that retired the process.
    pub generation: u64,
    /// graceful or forced.
    pub outcome: String,
    /// Time from retirement until drain finished, in milliseconds.
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
struct BackoffEntry {
    key: String,
    failures: u32,
    until: Instant,
}

#[derive(Clone)]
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
    commands: Vec<PluginCommand>,
    event_subscriptions: Vec<PluginEventSubscription>,
    interceptors: Vec<InterceptorDeclaration>,
    manifest_digest: String,
    scope: String,
    consent: String,
    publisher: Option<String>,
    trust_label: String,
    signature: String,
    signing_key_id: Option<String>,
    trust_warning: Option<String>,
    isolation: String,
    isolation_warning: Option<String>,
    resource_limits: bool,
    generation: u64,
    input_key: String,
    pid: u32,
}

impl PluginEntry {
    fn projection(&self) -> Value {
        json!({
            "name": self.name,
            "generation": self.generation,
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
            "commands": self.commands.len(),
            "event_subscriptions": self.event_subscriptions.len(),
            "interceptors": self.interceptors.len(),
            "version": self.manifest.version,
            "description": self.manifest.description,
            "manifest_digest": self.manifest_digest,
            "scope": self.scope,
            "consent": self.consent,
            "publisher": self.publisher,
            "trust_label": self.trust_label,
            "signature": self.signature,
            "signing_key_id": self.signing_key_id,
            "trust_warning": self.trust_warning,
            "isolation": self.isolation,
            "isolation_warning": self.isolation_warning,
            "resource_limits": self.resource_limits,
            "recent_logs": self.host.as_ref()
                .and_then(|host| host.try_lock().ok())
                .map_or_else(Vec::new, |host| host.logs()),
            "declared_capabilities": self.manifest.declared_capabilities(),
            "ui_capabilities": PluginTarget::ALL
                .into_iter()
                .map(|target| (target.as_str(), self.manifest.ui_capabilities(target)))
                .collect::<BTreeMap<&str, Vec<String>>>(),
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
    event_sequence: AtomicU64,
    event_cursor: AtomicU64,
    audit_sequence: AtomicU64,
    events_in_flight: Arc<AtomicUsize>,
    audit: Mutex<VecDeque<AuditRecord>>,
    event_replay: Mutex<VecDeque<EventDispatchResult>>,
    interceptor_stats: intercept::InterceptorStats,
    managed: Mutex<Option<crate::replen_config::EffectiveManaged>>,
    layers: crate::replen_config::Layers,
    generation: AtomicU64,
    reload_lock: Mutex<()>,
    reload_backoff: Mutex<BTreeMap<String, BackoffEntry>>,
    drains: Arc<Mutex<Vec<PluginDrainRecord>>>,
    pending_drains: Arc<(Mutex<usize>, Condvar)>,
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
        let layers = crate::replen_config::Layers::discover(workspace, None);
        Self::load_with_layers(workspace, state_root, timeout_ms, trust_path, layers)
    }

    /// Load with an explicit configuration layer set (embedding and tests).
    ///
    /// The daemon uses the discovered layers; a host that supplies a custom
    /// managed policy source can pass it here.
    #[must_use]
    pub fn load_with_layers(
        workspace: &Path,
        state_root: Option<&Path>,
        timeout_ms: u64,
        trust_path: Option<&Path>,
        layers: crate::replen_config::Layers,
    ) -> Self {
        let state_root = state_root.map_or_else(
            || workspace.join(".replen").join("state"),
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
            event_sequence: AtomicU64::new(0),
            event_cursor: AtomicU64::new(0),
            audit_sequence: AtomicU64::new(0),
            events_in_flight: Arc::new(AtomicUsize::new(0)),
            audit: Mutex::new(VecDeque::new()),
            event_replay: Mutex::new(VecDeque::new()),
            interceptor_stats: intercept::InterceptorStats::default(),
            managed: Mutex::new(None),
            layers,
            generation: AtomicU64::new(0),
            reload_lock: Mutex::new(()),
            reload_backoff: Mutex::new(BTreeMap::new()),
            drains: Arc::new(Mutex::new(Vec::new())),
            pending_drains: Arc::new((Mutex::new(0), Condvar::new())),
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
    pub const fn kv(&self) -> &PluginKvStore {
        &self.kv
    }

    /// Monotonic projection revision, bumped on lifecycle/cache/KV changes.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Last applied plugin generation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Completed drain records for retired plugin processes.
    #[must_use]
    pub fn drain_records(&self) -> Vec<PluginDrainRecord> {
        lock(&self.drains).clone()
    }

    /// Wait until every retired plugin process has drained, bounded by timeout.
    #[must_use]
    pub fn wait_for_drains(&self, timeout: Duration) -> bool {
        let (count, condvar) = &*self.pending_drains;
        let deadline = Instant::now() + timeout;
        let mut pending = lock(count);
        loop {
            if *pending == 0 {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (next, _) = condvar
                .wait_timeout(pending, deadline.saturating_duration_since(now))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending = next;
        }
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
        let records = self.audit_records();
        let audit = records.into_iter().rev().take(16).collect::<Vec<_>>();
        let value = json!({
            "revision": revision,
            "generation": self.generation(),
            "metrics": self.counters.snapshot(),
            "plugins": plugins,
            "audit": audit,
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
        active.sort_by_key(|entry| entry.name != "replen-ui");
        let result = active
            .into_iter()
            .map(|entry| {
                let capabilities = entry.manifest.ui_capabilities(surface);
                let allows = |capability: &str| capabilities.iter().any(|item| item == capability);
                SurfacePlugin {
                    name: entry.name.clone(),
                    pane: allows("ui:pane").then(|| entry.pane.clone()).flatten(),
                    control: allows("ui:control")
                        .then(|| entry.control.clone())
                        .flatten(),
                    keybindings: if allows("ui:keys") {
                        entry.keybindings.clone()
                    } else {
                        Vec::new()
                    },
                }
            })
            .collect();
        drop(entries);
        result
    }

    /// Host for one plugin by name regardless of UI surface.
    #[must_use]
    pub fn host_named(&self, name: &str) -> Option<Arc<Mutex<PluginHost>>> {
        let name = super::canonical_plugin_name(name);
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
        let name = super::canonical_plugin_name(name);
        let entry = entries.get(name)?;
        let host = entry
            .ui_targets
            .contains(&surface)
            .then(|| entry.host.as_ref().map(Arc::clone))
            .flatten();
        drop(entries);
        host
    }

    fn surface_allows(&self, name: &str, surface: PluginTarget, capability: &str) -> bool {
        let entries = lock(&self.entries);
        let name = super::canonical_plugin_name(name);
        entries.get(name).is_some_and(|entry| {
            entry
                .manifest
                .ui_capabilities(surface)
                .iter()
                .any(|item| item == capability)
        })
    }

    /// First UI plugin host applicable to a surface (preferring replen-ui).
    #[must_use]
    pub fn host_on(&self, surface: PluginTarget) -> Option<Arc<Mutex<PluginHost>>> {
        let entries = lock(&self.entries);
        let preferred = entries
            .get("replen-ui")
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
        let plugin = super::canonical_plugin_name(plugin);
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
        let plugin = super::canonical_plugin_name(plugin);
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
        let plugin = super::canonical_plugin_name(plugin);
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
    pub fn reload(&self) {
        let generation = self.generation().saturating_add(1);
        let _ = self.reload_staged(generation, Duration::from_millis(250));
    }

    /// Stage changed plugins, health-check them, swap atomically, and drain
    /// retired processes after the grace window.
    ///
    /// Unchanged plugins keep their running process. A failed stage keeps the
    /// previous entry callable and records a typed failure. Repeated failures
    /// for the same input key back off instead of restarting in a storm.
    pub fn reload_staged(&self, generation: u64, grace: Duration) -> PluginReloadReport {
        let _reload_guard = lock(&self.reload_lock);
        self.generation.store(generation, Ordering::SeqCst);
        // Keep the last-good entries visible while the staged reload builds
        // its replacement map: snapshots read `entries` during the reload, and
        // an empty map there makes plugins and their commands vanish for the
        // duration of a rebuild.
        let old = lock(&self.entries).clone();
        let config = RuntimeConfig::discover(&self.workspace, &self.layers);
        (*lock(&self.managed)).clone_from(&config.managed);
        let cache = PluginBuildCache::new(config.cache_root.clone());
        let trust_path = self
            .trust_path
            .clone()
            .or_else(crate::replen_config::default_trust_path);
        let trust_gate = trust_path
            .as_ref()
            .and_then(|path| crate::replen_config::TrustGate::new(&self.workspace, path).ok());
        let publisher_trust = trust_path
            .as_deref()
            .map(security::publisher_trust_path_beside)
            .map_or_else(
                || Ok(security::PublisherTrust::empty()),
                |path| security::PublisherTrust::load(&path),
            );
        let host_env = launch::host_environment();
        let mut run = ReloadRun {
            runtime: self,
            generation,
            grace,
            config,
            cache,
            trust_gate,
            publisher_trust,
            host_env,
            old,
            next: BTreeMap::new(),
            report: PluginReloadReport {
                generation,
                reloaded: Vec::new(),
                unchanged: Vec::new(),
                failed: Vec::new(),
                skipped_backoff: Vec::new(),
            },
            to_drain: Vec::new(),
            seen: BTreeSet::new(),
        };
        run.scan_discovery();
        run.finalize()
    }

    fn record_backoff(&self, plugin: &str, key: &str) {
        let mut backoff = lock(&self.reload_backoff);
        let entry = backoff
            .entry(plugin.to_owned())
            .or_insert_with(|| BackoffEntry {
                key: key.to_owned(),
                failures: 0,
                until: Instant::now(),
            });
        if entry.key == key {
            entry.failures = entry.failures.saturating_add(1);
        } else {
            key.clone_into(&mut entry.key);
            entry.failures = 1;
        }
        let shift = entry.failures.saturating_sub(1).min(6);
        let delay_ms = 1_000_u64.saturating_mul(1_u64 << shift).min(5_000);
        entry.until = Instant::now() + Duration::from_millis(delay_ms);
        drop(backoff);
    }

    fn backoff_active(&self, plugin: &str, key: &str) -> bool {
        lock(&self.reload_backoff)
            .get(plugin)
            .is_some_and(|entry| entry.key == key && Instant::now() < entry.until)
    }

    fn clear_backoff(&self, plugin: &str) {
        lock(&self.reload_backoff).remove(plugin);
    }

    fn spawn_drain(
        &self,
        plugin: String,
        host: Arc<Mutex<PluginHost>>,
        pid: u32,
        generation: u64,
        grace: Duration,
    ) {
        {
            let (count, _) = &*self.pending_drains;
            let mut pending = lock(count);
            *pending = pending.saturating_add(1);
        }
        let drains = Arc::clone(&self.drains);
        let pending = Arc::clone(&self.pending_drains);
        thread::spawn(move || {
            let started = Instant::now();
            if !grace.is_zero() {
                thread::sleep(grace);
            }
            let mut outcome = String::from("graceful");
            match host.try_lock() {
                Ok(mut guard) => guard.shutdown_in_place(),
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().shutdown_in_place(),
                Err(TryLockError::WouldBlock) => {
                    outcome = String::from("forced");
                    let _ = kill(Pid::from_raw(pid.cast_signed()), Signal::SIGKILL);
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        match host.try_lock() {
                            Ok(mut guard) => {
                                guard.shutdown_in_place();
                                break;
                            }
                            Err(TryLockError::Poisoned(poisoned)) => {
                                poisoned.into_inner().shutdown_in_place();
                                break;
                            }
                            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                                thread::sleep(Duration::from_millis(10));
                            }
                            Err(TryLockError::WouldBlock) => break,
                        }
                    }
                }
            }
            lock(&drains).push(PluginDrainRecord {
                plugin,
                generation,
                outcome,
                duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            });
            let (count, condvar) = &*pending;
            {
                let mut pending = lock(count);
                *pending = pending.saturating_sub(1);
                drop(pending);
                condvar.notify_all();
            }
        });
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
        let plugin = super::canonical_plugin_name(plugin);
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
                self.push_audit("action", Some(plugin), tool, "ok");
                Ok(value)
            }
            Err(error) => {
                let decision = error_label(&error);
                self.handle_call_failure(plugin, &host, &error);
                self.push_audit("action", Some(plugin), tool, decision);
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
        let plugin = super::canonical_plugin_name(plugin);
        if !self.surface_allows(plugin, surface, "ui:control") {
            return Err(PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no ui:control contribution on {}",
                surface.as_str()
            )));
        }
        if !self.surface_allows(plugin, surface, "ui:control") {
            return Err(PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no ui:control contribution on {}",
                surface.as_str()
            )));
        }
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
                self.push_audit("action", Some(plugin), "ui_control", "ok");
                self.bump_revision();
                Ok(value)
            }
            Err(error) => {
                let decision = error_label(&error);
                self.handle_call_failure(plugin, &host, &error);
                self.push_audit("action", Some(plugin), "ui_control", decision);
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
        let plugin = super::canonical_plugin_name(plugin);
        let id = super::canonical_action_id(id);
        let id = id.as_ref();
        if !self.surface_allows(plugin, surface, "ui:keys") {
            return Err(PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no ui:keys contribution on {}",
                surface.as_str()
            )));
        }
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
                self.push_audit("action", Some(plugin), id, "ok");
                self.bump_revision();
                Ok(effects)
            }
            Err(error) => {
                let decision = error_label(&error);
                self.handle_call_failure(plugin, &host, &error);
                self.push_audit("action", Some(plugin), id, decision);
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
        let allows = |entry: &PluginEntry| {
            entry.ui_targets.contains(&surface)
                && entry
                    .manifest
                    .ui_capabilities(surface)
                    .iter()
                    .any(|capability| capability == "ui:control")
        };
        if let Some(name) = requested {
            let canonical = super::canonical_plugin_name(name);
            if entries.get(canonical).is_some_and(allows) {
                return Some(canonical.to_owned());
            }
        }
        entries
            .get("replen-ui")
            .filter(|entry| allows(entry))
            .map(|entry| entry.name.clone())
            .or_else(|| {
                entries
                    .values()
                    .find(|entry| allows(entry))
                    .map(|entry| entry.name.clone())
            })
    }

    /// Commands exposed on one surface by enabled UI plugins.
    #[must_use]
    pub fn command_projections(&self, surface: PluginTarget) -> Vec<Value> {
        let entries = lock(&self.entries);
        let mut projections = Vec::new();
        for entry in entries.values() {
            if !entry.ui_targets.contains(&surface) {
                continue;
            }
            for command in &entry.commands {
                if !command.surfaces.contains(&surface) {
                    continue;
                }
                projections.push(json!({
                    "plugin": entry.name,
                    "id": command.id,
                    "title": command.title,
                    "description": command.description,
                    "contexts": command.contexts,
                    "surfaces": command.surfaces.iter().map(|target| target.as_str()).collect::<Vec<_>>(),
                    "palette": command.palette,
                    "slash": command.slash,
                    "keys": command.keys,
                }));
            }
        }
        drop(entries);
        projections
    }

    /// Invoke one plugin command on a surface with validation and recovery.
    ///
    /// # Errors
    ///
    /// Refuses surfaces/commands without a matching declaration and returns
    /// plugin/protocol errors after failure handling.
    pub fn invoke_command(
        &self,
        plugin: &str,
        surface: PluginTarget,
        id: &str,
        context: Value,
    ) -> Result<Vec<HostEffect>, PluginError> {
        let plugin = super::canonical_plugin_name(plugin);
        let id = super::canonical_action_id(id);
        let id = id.as_ref();
        let host = self.host_named_on(plugin, surface).ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` has no UI contribution on {}",
                surface.as_str()
            ))
        })?;
        let declared = {
            let entries = lock(&self.entries);
            entries.get(plugin).is_some_and(|entry| {
                entry
                    .commands
                    .iter()
                    .any(|command| command.id == id && command.surfaces.contains(&surface))
            })
        };
        if !declared {
            return Err(PluginError::CapabilityDenied(format!(
                "plugin `{plugin}` did not register command `{id}` on {}",
                surface.as_str()
            )));
        }
        self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
        let result = {
            let mut guard = lock(&host);
            guard.invoke_command(id, context)
        };
        match result {
            Ok(effects) => {
                self.record_rpc_success(plugin);
                self.push_audit("action", Some(plugin), id, "ok");
                self.bump_revision();
                Ok(effects)
            }
            Err(error) => {
                let decision = error_label(&error);
                self.handle_call_failure(plugin, &host, &error);
                self.push_audit("action", Some(plugin), id, decision);
                Err(error)
            }
        }
    }

    /// Invoke a command registered by any surface plugin that declared it.
    ///
    /// # Errors
    ///
    /// Returns capability/protocol errors from the selected plugin.
    pub fn invoke_command_any(
        &self,
        surface: PluginTarget,
        id: &str,
        context: Value,
    ) -> Result<(String, Vec<HostEffect>), PluginError> {
        let id = super::canonical_action_id(id);
        let id = id.as_ref();
        let name = {
            let entries = lock(&self.entries);
            entries
                .values()
                .filter(|entry| entry.ui_targets.contains(&surface))
                .find(|entry| {
                    entry
                        .commands
                        .iter()
                        .any(|command| command.id == id && command.surfaces.contains(&surface))
                })
                .map(|entry| entry.name.clone())
        }
        .ok_or_else(|| {
            PluginError::CapabilityDenied(format!(
                "no plugin command `{id}` is registered for {}",
                surface.as_str()
            ))
        })?;
        let effects = self.invoke_command(&name, surface, id, context)?;
        Ok((name, effects))
    }

    /// Return the last completed async event cursor.
    #[must_use]
    pub fn event_cursor(&self) -> u64 {
        self.event_cursor.load(Ordering::Relaxed)
    }

    /// Replay completed event summaries after a cursor in sequence order.
    #[must_use]
    pub fn events_since(&self, cursor: u64) -> Vec<EventDispatchResult> {
        let replay = lock(&self.event_replay);
        replay
            .iter()
            .filter(|entry| entry.sequence > cursor)
            .cloned()
            .collect()
    }

    /// Return retained bounded audit records in chronological order.
    #[must_use]
    pub fn audit_records(&self) -> Vec<AuditRecord> {
        lock(&self.audit).iter().cloned().collect()
    }

    /// Aggregate interceptor decision and latency metrics.
    #[must_use]
    pub fn interceptor_metrics(&self) -> InterceptorMetrics {
        self.interceptor_stats.snapshot()
    }

    fn ordered_interceptors(&self, point: Option<&str>) -> Vec<(String, InterceptorDeclaration)> {
        let entries = lock(&self.entries);
        let managed = lock(&self.managed);
        let mut items = Vec::new();
        for entry in entries.values() {
            if !entry.manifest.allows("interceptor:register") {
                continue;
            }
            for declaration in &entry.interceptors {
                if point.is_some_and(|wanted| declaration.point != wanted) {
                    continue;
                }
                if managed.as_ref().is_some_and(|managed| {
                    managed.blocks_interceptor(&declaration.id, &declaration.point)
                }) {
                    continue;
                }
                items.push((entry.name.clone(), declaration.clone()));
            }
        }
        drop(managed);
        drop(entries);
        items.sort_by(|(plugin_a, a), (plugin_b, b)| {
            a.point
                .cmp(&b.point)
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| plugin_a.cmp(plugin_b))
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    /// Deterministic ordered registry of registered interceptors with conflict
    /// diagnostics for equal point/priority declarations.
    #[must_use]
    pub fn interceptor_registry(&self, point: Option<&str>) -> Vec<Value> {
        let items = self.ordered_interceptors(point);
        let mut counts: BTreeMap<(String, i32), usize> = BTreeMap::new();
        for (_, declaration) in &items {
            *counts
                .entry((declaration.point.clone(), declaration.priority))
                .or_default() += 1;
        }
        items
            .iter()
            .take(64)
            .enumerate()
            .map(|(index, (plugin, declaration))| {
                let conflict = counts
                    .get(&(declaration.point.clone(), declaration.priority))
                    .copied()
                    .unwrap_or(0)
                    > 1;
                json!({
                    "order": index + 1,
                    "plugin": plugin,
                    "id": declaration.id,
                    "point": declaration.point,
                    "priority": declaration.priority,
                    "conflict": conflict,
                    "failure_policy": intercept::failure_policy(&declaration.point).as_str(),
                })
            })
            .collect()
    }

    /// Run the deterministic interceptor chain for one non-security point.
    ///
    /// # Errors
    ///
    /// Refuses protected or unknown points, malformed inputs, explicit denial
    /// and fail-closed timeout/crash/malformed failures.
    pub fn intercept(
        self: &Arc<Self>,
        point: &str,
        input: Value,
    ) -> Result<InterceptorRun, PluginError> {
        if let Err(error) = intercept::validate_interception_point(point) {
            let decision = if intercept::is_protected_interception_point(point) {
                "protected_refused"
            } else {
                "unknown_refused"
            };
            self.push_audit("interceptor", None, point, decision);
            return Err(error);
        }
        if let Err(error) = intercept::validate_interceptor_input(point, &input) {
            self.push_audit("interceptor", None, point, "invalid_input");
            return Err(error);
        }
        let declarations = self.ordered_interceptors(Some(point));
        if declarations.is_empty() {
            return Ok(InterceptorRun {
                point: point.to_owned(),
                output: input,
                traces: Vec::new(),
            });
        }
        let hosts = self.interceptor_hosts(declarations);
        let policy = intercept::failure_policy(point);
        let mut current = input;
        let mut traces = Vec::new();
        for ResolvedInterceptor {
            plugin,
            declaration,
            host,
        } in hosts
        {
            let action = format!("{}:{}", point, declaration.id);
            let Some(host) = host else {
                let error = PluginError::Protocol(format!(
                    "interceptor {} on {} has no running host",
                    declaration.id, point
                ));
                let label = error_label(&error);
                let decision = match policy {
                    FailurePolicy::FailClosed => format!("failed:{label}"),
                    FailurePolicy::FailOpen => format!("failed_open:{label}"),
                };
                self.interceptor_stats.record(&decision, 0);
                self.push_audit("interceptor", Some(&plugin), &action, &decision);
                traces.push(intercept::trace_record(
                    &plugin,
                    &declaration.id,
                    point,
                    &decision,
                    0,
                ));
                if policy == FailurePolicy::FailClosed {
                    return Err(error);
                }
                continue;
            };
            let started = Instant::now();
            self.counters.rpc_calls.fetch_add(1, Ordering::Relaxed);
            let result = {
                let mut guard = lock(&host);
                guard.invoke_interceptor(&declaration.id, point, current.clone())
            };
            let latency_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let step = InterceptorStep {
                plugin: &plugin,
                host: &host,
                action: &action,
                point,
                id: &declaration.id,
                latency_us,
                policy,
            };
            match result {
                Ok(response) => {
                    self.apply_interceptor_response(&step, response, &mut current, &mut traces)?;
                }
                Err(error) => {
                    self.record_interceptor_failure(&step, error, &mut traces)?;
                }
            }
        }
        Ok(InterceptorRun {
            point: point.to_owned(),
            output: current,
            traces,
        })
    }

    fn interceptor_hosts(
        &self,
        declarations: Vec<(String, InterceptorDeclaration)>,
    ) -> Vec<ResolvedInterceptor> {
        let entries = lock(&self.entries);
        declarations
            .into_iter()
            .map(|(plugin, declaration)| {
                let host = entries
                    .get(&plugin)
                    .and_then(|entry| entry.host.as_ref().map(Arc::clone));
                ResolvedInterceptor {
                    plugin,
                    declaration,
                    host,
                }
            })
            .collect()
    }

    fn record_interceptor_success(
        &self,
        step: &InterceptorStep<'_>,
        decision: &str,
        traces: &mut Vec<intercept::InterceptorTrace>,
    ) {
        self.record_rpc_success(step.plugin);
        self.interceptor_stats.record(decision, step.latency_us);
        self.push_audit("interceptor", Some(step.plugin), step.action, decision);
        traces.push(intercept::trace_record(
            step.plugin,
            step.id,
            step.point,
            decision,
            step.latency_us,
        ));
    }

    fn apply_interceptor_response(
        &self,
        step: &InterceptorStep<'_>,
        response: InterceptorResponse,
        current: &mut Value,
        traces: &mut Vec<intercept::InterceptorTrace>,
    ) -> Result<(), PluginError> {
        match response {
            InterceptorResponse::Allow => {
                self.record_interceptor_success(step, "allow", traces);
            }
            InterceptorResponse::Modify { output } => {
                match intercept::apply_interceptor_output(step.point, current, &output) {
                    Ok(_changed) => self.record_interceptor_success(step, "modify", traces),
                    Err(error) => self.record_interceptor_failure(step, error, traces)?,
                }
            }
            InterceptorResponse::Deny { reason } => {
                self.record_interceptor_success(step, "deny", traces);
                let reason = if reason.trim().is_empty() {
                    String::from("interceptor denied the action")
                } else {
                    reason
                };
                return Err(PluginError::CapabilityDenied(reason));
            }
        }
        Ok(())
    }

    fn record_interceptor_failure(
        &self,
        step: &InterceptorStep<'_>,
        error: PluginError,
        traces: &mut Vec<intercept::InterceptorTrace>,
    ) -> Result<(), PluginError> {
        let label = error_label(&error);
        self.handle_call_failure(step.plugin, step.host, &error);
        let decision = match step.policy {
            FailurePolicy::FailClosed => format!("failed:{label}"),
            FailurePolicy::FailOpen => format!("failed_open:{label}"),
        };
        self.interceptor_stats.record(&decision, step.latency_us);
        self.push_audit("interceptor", Some(step.plugin), step.action, &decision);
        traces.push(intercept::trace_record(
            step.plugin,
            step.id,
            step.point,
            &decision,
            step.latency_us,
        ));
        match step.policy {
            FailurePolicy::FailClosed => Err(error),
            FailurePolicy::FailOpen => Ok(()),
        }
    }

    /// Dispatch one typed event asynchronously to subscribed plugins.
    ///
    /// Enqueue returns immediately; delivery runs on a bounded worker thread
    /// with per-call plugin timeouts, cancellation and per-plugin isolation.
    ///
    /// # Errors
    ///
    /// Refuses unknown topics, oversized payloads and a full event queue.
    pub fn dispatch_event(
        self: &Arc<Self>,
        topic: &str,
        payload: Value,
    ) -> Result<EventDispatch, PluginError> {
        if !EVENT_TOPICS.contains(&topic) {
            return Err(PluginError::Protocol(format!(
                "unknown event topic `{topic}`"
            )));
        }
        let encoded = serde_json::to_vec(&payload)
            .map_err(|error| PluginError::Protocol(error.to_string()))?;
        if encoded.len() > MAX_EVENT_PAYLOAD_BYTES {
            return Err(PluginError::Protocol(format!(
                "event payload is {} bytes; limit is {MAX_EVENT_PAYLOAD_BYTES}",
                encoded.len()
            )));
        }
        let accepted =
            self.events_in_flight
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    (current < MAX_EVENTS_IN_FLIGHT).then_some(current + 1)
                });
        if accepted.is_err() {
            self.push_audit("event", None, topic, "queue_full");
            return Err(PluginError::Protocol(String::from(
                "plugin event queue is full",
            )));
        }
        let sequence = self.event_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let subscribers = self.event_subscribers(topic, &payload);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::clone(&cancelled);
        let runtime = Arc::clone(self);
        let event = topic.to_owned();
        let payload_for_thread = payload;
        let join = thread::spawn(move || {
            let _in_flight = InFlightGuard(Arc::clone(&runtime.events_in_flight));
            let (deliveries, was_cancelled) =
                runtime.deliver_event(subscribers, &event, &payload_for_thread, &cancel_flag);
            runtime.event_cursor.fetch_max(sequence, Ordering::Relaxed);
            let result = EventDispatchResult {
                sequence,
                event: event.clone(),
                deliveries,
                cancelled: was_cancelled,
            };
            runtime.push_event_replay(result.clone());
            let decision = if was_cancelled {
                "cancelled"
            } else if result
                .deliveries
                .iter()
                .any(|item| item.decision.starts_with("failed"))
            {
                "partial_failure"
            } else {
                "delivered"
            };
            runtime.push_audit("event", None, &event, decision);
            result
        });
        Ok(EventDispatch {
            sequence,
            cancelled,
            join: Some(join),
        })
    }

    fn event_subscribers(
        &self,
        topic: &str,
        payload: &Value,
    ) -> Vec<(String, Arc<Mutex<PluginHost>>)> {
        let entries = lock(&self.entries);
        entries
            .values()
            .filter_map(|entry| {
                if !entry.manifest.allows("hook:observe") {
                    return None;
                }
                let host = entry.host.as_ref()?;
                let subscribed = entry.event_subscriptions.iter().any(|subscription| {
                    subscription.topic == topic
                        && event_filters_match(&subscription.filters, payload)
                });
                subscribed.then(|| (entry.name.clone(), Arc::clone(host)))
            })
            .collect()
    }

    fn deliver_event(
        &self,
        subscribers: Vec<(String, Arc<Mutex<PluginHost>>)>,
        event: &str,
        payload: &Value,
        cancel_flag: &AtomicBool,
    ) -> (Vec<EventDeliveryResult>, bool) {
        let mut deliveries = Vec::new();
        let mut was_cancelled = false;
        for (plugin, host) in subscribers {
            if cancel_flag.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
            let result = loop {
                if cancel_flag.load(Ordering::Relaxed) {
                    was_cancelled = true;
                    break None;
                }
                match host.try_lock() {
                    Ok(mut guard) => {
                        break Some(guard.observe_hook(event, payload.clone()));
                    }
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                        break Some(poisoned.into_inner().observe_hook(event, payload.clone()));
                    }
                    Err(std::sync::TryLockError::WouldBlock) => thread::yield_now(),
                }
            };
            let Some(result) = result else {
                break;
            };
            match result {
                Ok(_) => deliveries.push(EventDeliveryResult {
                    plugin,
                    event: event.to_owned(),
                    decision: String::from("observed"),
                }),
                Err(error) => {
                    let decision = format!("failed:{}", error_label(&error));
                    deliveries.push(EventDeliveryResult {
                        plugin: plugin.clone(),
                        event: event.to_owned(),
                        decision,
                    });
                    self.handle_call_failure(&plugin, &host, &error);
                }
            }
            if cancel_flag.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
        }
        (deliveries, was_cancelled)
    }

    fn push_audit(&self, kind: &str, plugin: Option<&str>, action: &str, decision: &str) {
        let sequence = self.audit_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let mut audit = lock(&self.audit);
        audit.push_back(AuditRecord {
            sequence,
            kind: kind.to_owned(),
            plugin: plugin.map(str::to_owned),
            action: bound_text(action),
            decision: bound_text(decision),
        });
        while audit.len() > MAX_AUDIT_RECORDS {
            audit.pop_front();
        }
        drop(audit);
    }

    fn push_event_replay(&self, result: EventDispatchResult) {
        let mut replay = lock(&self.event_replay);
        let position = replay
            .iter()
            .position(|entry| entry.sequence > result.sequence)
            .unwrap_or(replay.len());
        replay.insert(position, result);
        while replay.len() > MAX_EVENT_REPLAY {
            replay.pop_front();
        }
        drop(replay);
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
        let id = super::canonical_action_id(id);
        let id = id.as_ref();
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
        let plugin = super::canonical_plugin_name(plugin);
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
                self.push_audit("action", Some(plugin), "ui_control", "ok");
                Ok(value)
            }
            Err(error) => {
                let decision = error_label(&error);
                self.handle_call_failure(plugin, &host, &error);
                self.push_audit("action", Some(plugin), "ui_control", decision);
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
                // Do not probe ui_control/ui_pane during failure recovery: the
                // plugin's failure trigger may still be active, and a hanging
                // control request would leave the freshly restarted process
                // blocked (then every later call times out after recovery).
                // Keep the last-good control/pane and refresh only registration.
                let (registration, pid) = {
                    let guard = lock(host);
                    (guard.registration().clone(), guard.pid())
                };
                let mut entries = lock(&self.entries);
                if let Some(entry) = entries.get_mut(plugin) {
                    entry.status = PluginStatus::Running;
                    entry.restarts = entry.restarts.saturating_add(1);
                    entry.pid = pid;
                    entry.last_error = None;
                    entry.keybindings = registration.keybindings;
                    entry.commands = registration.commands;
                    entry.event_subscriptions = registration.event_subscriptions;
                    entry.interceptors = registration.interceptors;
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

struct PendingPlugin {
    name: String,
    manifest: PluginManifest,
    ui_targets: Vec<PluginTarget>,
    manifest_digest: String,
    consent: String,
    input_key: String,
    assessment: security::TrustAssessment,
}

struct StagedPlugin {
    name: String,
    manifest: PluginManifest,
    ui_targets: Vec<PluginTarget>,
    manifest_digest: String,
    scope: String,
    consent: String,
    input_key: String,
    assessment: security::TrustAssessment,
    host: PluginHost,
}

struct ResolvedInterceptor {
    plugin: String,
    declaration: InterceptorDeclaration,
    host: Option<Arc<Mutex<PluginHost>>>,
}

struct InterceptorStep<'a> {
    plugin: &'a str,
    host: &'a Arc<Mutex<PluginHost>>,
    action: &'a str,
    point: &'a str,
    id: &'a str,
    latency_us: u64,
    policy: FailurePolicy,
}

struct ReloadRun<'a> {
    runtime: &'a PluginRuntime,
    generation: u64,
    grace: Duration,
    config: RuntimeConfig,
    cache: PluginBuildCache,
    trust_gate: Option<crate::replen_config::TrustGate>,
    publisher_trust: Result<security::PublisherTrust, PluginError>,
    host_env: Vec<(OsString, OsString)>,
    old: BTreeMap<String, PluginEntry>,
    next: BTreeMap<String, PluginEntry>,
    report: PluginReloadReport,
    to_drain: Vec<(String, Arc<Mutex<PluginHost>>, u32)>,
    seen: BTreeSet<String>,
}

impl ReloadRun<'_> {
    fn scan_discovery(&mut self) {
        let discovery = Discovery::for_workspace(&self.runtime.workspace);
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
                self.process_directory(scope, &directory);
            }
        }
    }

    fn process_directory(&mut self, scope: PluginScope, directory: &Path) {
        let Some(directory_name) = directory
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            return;
        };
        if directory_name.starts_with('.') {
            return;
        }
        let manifest_path = directory.join("plugin.toml");
        if !manifest_path.is_file() {
            return;
        }
        let Some(manifest) = self.load_manifest(&directory_name, &manifest_path) else {
            return;
        };
        if manifest.name != directory_name || !self.seen.insert(manifest.name.clone()) {
            return;
        }
        let name = manifest.name.clone();
        if self
            .config
            .managed
            .as_ref()
            .is_some_and(|managed| !managed.allows_plugin(&name))
        {
            self.retire(&name);
            return;
        }
        if let Some(over) = self.config.overrides.get(&name)
            && !over.enabled
        {
            self.retire(&name);
            return;
        }
        let Some(ui_targets) = self.ui_targets_for(&name, &manifest) else {
            return;
        };
        let policy = self.effective_policy(&name);
        let outcome = match build_source_plugin(directory, &self.cache, policy) {
            Ok(outcome) => outcome,
            Err(error) => {
                let backoff = format!("build:{error}");
                self.fail(&name, Some(manifest), ui_targets, &error, Some(&backoff));
                return;
            }
        };
        let Some(assessment) = self.evaluate_trust(&manifest, &outcome, &name, &ui_targets) else {
            return;
        };
        let (consent, manifest_digest) =
            match self.trust_consent(scope, &manifest, &manifest_path, &outcome, &assessment) {
                Ok(values) => values,
                Err((manifest_digest, error)) => {
                    let backoff = format!("trust-pin:{manifest_digest}");
                    self.fail(&name, Some(manifest), ui_targets, &error, Some(&backoff));
                    return;
                }
            };
        let input_key = format!(
            "{manifest_digest}:{}:{:?}:{consent}:{:?}",
            outcome.report().digest,
            ui_targets,
            scope
        );
        let unchanged = self.old.get(&name).is_some_and(|previous| {
            previous.status == PluginStatus::Running && previous.input_key == input_key
        });
        if unchanged && let Some(mut kept) = self.old.remove(&name) {
            kept.generation = self.generation;
            kept.restarts = 0;
            kept.rpc_calls = 0;
            kept.failures = 0;
            kept.last_error = None;
            self.next.insert(name.clone(), kept);
            self.report.unchanged.push(name);
            return;
        }
        if self.runtime.backoff_active(&name, &input_key) && self.old.contains_key(&name) {
            if let Some(previous) = self.old.remove(&name) {
                self.next.insert(name.clone(), previous);
            }
            self.report.skipped_backoff.push(name);
            return;
        }
        let executable = outcome.executable().to_path_buf();
        let pending = PendingPlugin {
            name,
            manifest,
            ui_targets,
            manifest_digest,
            consent,
            input_key,
            assessment,
        };
        self.spawn_and_activate(scope, &manifest_path, &executable, pending);
    }

    fn load_manifest(
        &mut self,
        directory_name: &str,
        manifest_path: &Path,
    ) -> Option<PluginManifest> {
        match PluginManifest::load_source(manifest_path) {
            Ok(manifest) => Some(manifest),
            Err(error) => {
                self.fail(directory_name, None, Vec::new(), &error, None);
                None
            }
        }
    }

    fn ui_targets_for(&self, name: &str, manifest: &PluginManifest) -> Option<Vec<PluginTarget>> {
        let ui_targets = self
            .config
            .overrides
            .get(name)
            .and_then(|over| over.targets.as_ref())
            .map_or_else(
                || manifest.ui_targets(),
                |narrow| manifest.effective_targets(Some(narrow)).unwrap_or_default(),
            );
        if ui_targets.is_empty() && manifest.runtime_capabilities().is_empty() {
            return None;
        }
        Some(ui_targets)
    }

    fn effective_policy(&self, name: &str) -> BuildPolicy {
        let policy = self
            .config
            .policies
            .get(name)
            .copied()
            .unwrap_or(BuildPolicy::Auto);
        let auto_disallowed = self
            .config
            .managed
            .as_ref()
            .is_some_and(|managed| !managed.optional.allow_auto_build);
        if policy == BuildPolicy::Auto && auto_disallowed {
            BuildPolicy::Never
        } else {
            policy
        }
    }

    fn retire(&mut self, name: &str) {
        if let Some(previous) = self.old.remove(name)
            && let Some(host) = previous.host
        {
            self.to_drain.push((name.to_owned(), host, previous.pid));
        }
    }

    fn fail(
        &mut self,
        name: &str,
        manifest: Option<PluginManifest>,
        ui_targets: Vec<PluginTarget>,
        error: &PluginError,
        backoff: Option<&str>,
    ) {
        let kept = self.old.contains_key(name);
        record_failure(
            &mut self.next,
            &mut self.old,
            name,
            manifest,
            ui_targets,
            error,
        );
        self.report.failed.push(PluginReloadFailure {
            plugin: name.to_owned(),
            generation: self.generation,
            cause: error.to_string(),
            kept_old: kept,
        });
        if let Some(key) = backoff {
            self.runtime.record_backoff(name, key);
        }
    }

    fn evaluate_trust(
        &mut self,
        manifest: &PluginManifest,
        outcome: &BuildOutcome,
        name: &str,
        ui_targets: &[PluginTarget],
    ) -> Option<security::TrustAssessment> {
        let result = fs::read(outcome.executable())
            .map_err(PluginError::Io)
            .and_then(|bytes| match &self.publisher_trust {
                Ok(trust) => trust.evaluate(manifest, &bytes),
                Err(error) => Err(PluginError::Trust(error.to_string())),
            });
        match result {
            Ok(assessment) => Some(assessment),
            Err(error) => {
                let backoff = format!("trust:{error}");
                self.fail(
                    name,
                    Some(manifest.clone()),
                    ui_targets.to_vec(),
                    &error,
                    Some(&backoff),
                );
                None
            }
        }
    }

    fn trust_consent(
        &self,
        scope: PluginScope,
        manifest: &PluginManifest,
        manifest_path: &Path,
        outcome: &BuildOutcome,
        assessment: &security::TrustAssessment,
    ) -> Result<(String, String), (String, PluginError)> {
        let needs_trust = !matches!(outcome, BuildOutcome::Prebuilt(_))
            || Path::new(&manifest.entry).is_absolute()
            || assessment.signed;
        let manifest_digest = fs::read(manifest_path)
            .map_or_default(|bytes| blake3::hash(&bytes).to_hex().to_string());
        let trust_required = needs_trust
            && matches!(
                scope,
                PluginScope::Project | PluginScope::Ancestor | PluginScope::Custom
            );
        let consent = if trust_required {
            let accepted = self.trust_gate.as_ref().is_some_and(|gate| {
                fs::read(manifest_path)
                    .ok()
                    .and_then(|bytes| {
                        gate.artifact_for_file(
                            crate::replen_config::ArtifactKind::Plugin,
                            &manifest.name,
                            manifest_path,
                            &bytes,
                        )
                        .ok()
                    })
                    .is_some_and(|artifact| {
                        gate.check(&artifact) == crate::replen_config::Verdict::Accepted
                    })
            });
            if !accepted {
                return Err((
                    manifest_digest,
                    PluginError::CapabilityDenied(String::from(
                        "plugin source requires an accepted trust pin",
                    )),
                ));
            }
            String::from("trusted_pin")
        } else {
            scope.label().to_owned()
        };
        Ok((consent, manifest_digest))
    }

    fn spawn_and_activate(
        &mut self,
        scope: PluginScope,
        manifest_path: &Path,
        executable: &Path,
        pending: PendingPlugin,
    ) {
        let runtime_dir = self
            .runtime
            .state_root
            .join("plugins")
            .join(launch::RUNTIME_DIR_NAME)
            .join(&pending.manifest.name);
        let host = match PluginHost::spawn_with_executable_in(
            manifest_path,
            executable,
            self.runtime.timeout_ms,
            &runtime_dir,
            &self.host_env,
        ) {
            Ok(host) => host,
            Err(error) => {
                self.fail(
                    &pending.name,
                    Some(pending.manifest),
                    pending.ui_targets,
                    &error,
                    Some(&pending.input_key),
                );
                return;
            }
        };
        let staged = StagedPlugin {
            name: pending.name,
            manifest: pending.manifest,
            ui_targets: pending.ui_targets,
            manifest_digest: pending.manifest_digest,
            scope: scope.label().to_owned(),
            consent: pending.consent,
            input_key: pending.input_key,
            assessment: pending.assessment,
            host,
        };
        self.activate(staged);
    }

    fn activate(&mut self, mut staged: StagedPlugin) {
        let launch_report = staged.host.launch_report().clone();
        let control = staged.host.ui_control(json!({"type": "describe"})).ok();
        let pane = if staged.manifest.name == "replen-ui" {
            staged.host.pane_scene("ui-panels").ok()
        } else {
            None
        };
        let registration = staged.host.registration();
        let keybindings = registration.keybindings.clone();
        let commands = registration.commands.clone();
        let event_subscriptions = registration.event_subscriptions.clone();
        let interceptors = registration.interceptors.clone();
        let pid = staged.host.pid();
        if let Some(previous) = self.old.remove(&staged.name)
            && let Some(old_host) = previous.host
        {
            self.to_drain
                .push((staged.name.clone(), old_host, previous.pid));
        }
        self.next.insert(
            staged.name.clone(),
            PluginEntry {
                name: staged.name.clone(),
                manifest: staged.manifest,
                ui_targets: staged.ui_targets,
                host: Some(Arc::new(Mutex::new(staged.host))),
                pane,
                control: control.clone(),
                keybindings,
                commands,
                event_subscriptions,
                interceptors,
                manifest_digest: staged.manifest_digest,
                scope: staged.scope,
                consent: staged.consent,
                publisher: staged.assessment.publisher.clone(),
                trust_label: staged.assessment.label.clone(),
                signature: staged.assessment.signature.clone(),
                signing_key_id: staged.assessment.key_id.clone(),
                trust_warning: staged.assessment.warning,
                isolation: launch_report.isolation.clone(),
                isolation_warning: launch_report.warning.clone(),
                resource_limits: launch_report.resource_limits,
                status: PluginStatus::Running,
                restarts: 0,
                rpc_calls: 0,
                failures: 0,
                last_error: None,
                control_revision: u64::from(control.is_some()),
                generation: self.generation,
                input_key: staged.input_key,
                pid,
            },
        );
        self.runtime.clear_backoff(&staged.name);
        self.report.reloaded.push(staged.name);
    }

    fn finalize(mut self) -> PluginReloadReport {
        let old = std::mem::take(&mut self.old);
        let mut next = std::mem::take(&mut self.next);
        for (name, mut previous) in old {
            previous.status = PluginStatus::Failed;
            previous.last_error = Some(String::from("plugin unavailable during reload"));
            next.insert(name, previous);
        }
        *lock(&self.runtime.entries) = next;
        self.runtime.bump_revision();
        let to_drain = std::mem::take(&mut self.to_drain);
        for (name, host, pid) in to_drain {
            self.runtime
                .spawn_drain(name, host, pid, self.generation, self.grace);
        }
        self.runtime.push_audit(
            "reload",
            None,
            &format!("generation={}", self.generation),
            if self.report.failed.is_empty() {
                "ok"
            } else {
                "failed"
            },
        );
        self.report
    }
}

struct RuntimeConfig {
    overrides: BTreeMap<String, PluginOverride>,
    policies: BTreeMap<String, BuildPolicy>,
    cache_root: PathBuf,
    managed: Option<crate::replen_config::EffectiveManaged>,
}

impl RuntimeConfig {
    fn discover(workspace: &Path, layers: &crate::replen_config::Layers) -> Self {
        let resolved = crate::replen_config::resolve(layers).ok();
        let mut overrides = BTreeMap::new();
        let mut policies = BTreeMap::new();
        if let Some(resolved) = &resolved {
            for (name, settings) in &resolved.config().extensions.plugins {
                let canonical = super::canonical_plugin_name(name);
                let entry = PluginOverride {
                    enabled: settings.enabled,
                    targets: settings.targets.clone(),
                };
                let policy = match settings.build {
                    crate::replen_config::PluginBuildPolicy::Auto => BuildPolicy::Auto,
                    crate::replen_config::PluginBuildPolicy::Always => BuildPolicy::Always,
                    crate::replen_config::PluginBuildPolicy::Never => BuildPolicy::Never,
                };
                if canonical == name {
                    overrides.insert(canonical.to_owned(), entry);
                    policies.insert(canonical.to_owned(), policy);
                } else {
                    overrides.entry(canonical.to_owned()).or_insert(entry);
                    policies.entry(canonical.to_owned()).or_insert(policy);
                }
            }
        }
        let cache_root = std::env::var_os("REPLEN_CACHE_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                resolved.as_ref().and_then(|resolved| {
                    let home = std::env::var_os("HOME").map(PathBuf::from);
                    crate::replen_config::expand_tilde(
                        Path::new(&resolved.config().workspace.cache_dir),
                        home.as_deref(),
                    )
                })
            })
            .unwrap_or_else(|| workspace.join(".replen").join("cache"));
        Self {
            overrides,
            policies,
            cache_root: cache_root.join("plugins"),
            managed: resolved
                .as_ref()
                .map(|resolved| resolved.config().managed.clone()),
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
                commands: Vec::new(),
                event_subscriptions: Vec::new(),
                interceptors: Vec::new(),
                manifest_digest: String::new(),
                scope: String::new(),
                consent: String::from("refused"),
                publisher: None,
                trust_label: String::from("refused"),
                signature: String::from("refused"),
                signing_key_id: None,
                trust_warning: None,
                isolation: String::from("not_launched"),
                isolation_warning: None,
                resource_limits: false,
                status,
                restarts: 0,
                rpc_calls: 0,
                failures: 0,
                last_error: Some(error.to_string()),
                control_revision: 0,
                generation: 0,
                input_key: String::new(),
                pid: 0,
            },
        );
    }
}

const fn error_label(error: &PluginError) -> &'static str {
    match error {
        PluginError::Io(_) => "io",
        PluginError::Manifest(_) => "manifest",
        PluginError::Digest { .. } => "digest",
        PluginError::CapabilityDenied(_) => "capability_denied",
        PluginError::Protocol(_) => "protocol",
        PluginError::Timeout(_) => "timeout",
        PluginError::Remote(_) => "remote",
        PluginError::Storage(_) => "storage",
        PluginError::Trust(_) => "trust",
        PluginError::Signature(_) => "signature",
        PluginError::Revoked(_) => "revoked",
        PluginError::Launch(_) => "launch",
        PluginError::Registry(_) => "registry",
    }
}

fn event_filters_match(filters: &BTreeMap<String, String>, payload: &Value) -> bool {
    filters.iter().all(|(field, expected)| {
        let mut current = payload;
        for segment in field.split('.') {
            let Some(next) = current.get(segment) else {
                return false;
            };
            current = next;
        }
        match current {
            Value::String(value) => value == expected,
            Value::Number(value) => value.to_string() == *expected,
            Value::Bool(value) => value.to_string() == *expected,
            _ => false,
        }
    })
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
