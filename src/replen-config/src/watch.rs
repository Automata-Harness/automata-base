//! Debounced configuration watching and last-known-good reload state.
//!
//! The watcher observes the active layer directories (global, ancestors,
//! workspace and project) without touching runtime state. A save that editors
//! split into several filesystem events is debounced into one batch. The
//! caller resolves the whole layer set on every batch: configuration is small
//! and atomic files make a full resolve the only safe read.
//!
//! [`ReloadTracker`] is the pure state machine: it resolves, compares the new
//! effective value with the last accepted one, classifies config / permission
//! / extension changes, and on any error keeps the last-known-good value while
//! exposing the diagnostic. [`ConfigWatcher`] is the platform notification
//! edge over it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::RecursiveMode;
use notify_debouncer_full::{
    DebounceEventHandler, DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache,
    new_debouncer,
};

use crate::replen_config::{ConfigError, Layers, Resolved, resolve};

/// The parts of the effective configuration that changed in one reload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeSet {
    /// Any effective configuration value changed.
    pub config: bool,
    /// Permission policy layers or the effective permission table changed.
    pub permissions: bool,
    /// Extension enablement or target narrowing changed.
    pub extensions: bool,
}

impl ChangeSet {
    /// Whether anything changed.
    #[must_use]
    pub const fn any(self) -> bool {
        self.config || self.permissions || self.extensions
    }
}

/// A reload failure diagnostic; the last-known-good value stays in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadDiagnostic {
    /// The resolver's refusal, naming the file, line and key when known.
    pub message: String,
}

/// The result of resolving the layers once.
#[derive(Debug, Clone)]
pub enum ReloadOutcome {
    /// Nothing changed from the last accepted value.
    Unchanged {
        /// The accepted generation.
        generation: u64,
    },
    /// A new effective value was accepted.
    Updated {
        /// Incremented generation number.
        generation: u64,
        /// The new effective configuration.
        resolved: Box<Resolved>,
        /// What changed against the previous generation.
        changes: ChangeSet,
    },
    /// The configuration did not resolve; last-known-good remains current.
    Rejected {
        /// The generation still in force.
        generation: u64,
        /// Why the reload failed.
        diagnostic: ReloadDiagnostic,
    },
}

/// Last-known-good configuration and change classification.
#[derive(Debug, Default)]
pub struct ReloadTracker {
    last_good: Option<Resolved>,
    generation: u64,
    diagnostic: Option<ReloadDiagnostic>,
}

impl ReloadTracker {
    /// A tracker with no accepted generation yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed a tracker with an already resolved configuration.
    pub fn prime_with(&mut self, resolved: Resolved) {
        self.last_good = Some(resolved);
        self.generation = 1;
        self.diagnostic = None;
    }

    /// Resolve once and make that value the accepted generation.
    ///
    /// # Errors
    ///
    /// Returns the resolver refusal and records its diagnostic. A previous
    /// last-known-good value, if any, is preserved.
    pub fn prime(&mut self, layers: &Layers) -> Result<Resolved, ConfigError> {
        match resolve(layers) {
            Ok(resolved) => {
                self.prime_with(resolved.clone());
                Ok(resolved)
            }
            Err(error) => {
                self.diagnostic = Some(ReloadDiagnostic {
                    message: error.to_string(),
                });
                Err(error)
            }
        }
    }

    /// The last accepted effective configuration.
    #[must_use]
    pub const fn current(&self) -> Option<&Resolved> {
        self.last_good.as_ref()
    }

    /// The accepted generation; zero before the first accepted resolve.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// The latest rejection diagnostic, if the last reload failed.
    #[must_use]
    pub const fn diagnostic(&self) -> Option<&ReloadDiagnostic> {
        self.diagnostic.as_ref()
    }

    /// Resolve the layers and classify the outcome against last-known-good.
    ///
    /// An invalid reload never replaces `current`; it records the diagnostic
    /// and reports the generation that remains in force.
    pub fn reload(&mut self, layers: &Layers) -> ReloadOutcome {
        match resolve(layers) {
            Ok(resolved) => {
                self.diagnostic = None;
                if let Some(previous) = &self.last_good {
                    let changes = differences(previous, &resolved);
                    if !changes.any() {
                        return ReloadOutcome::Unchanged {
                            generation: self.generation,
                        };
                    }
                    self.generation += 1;
                    self.last_good = Some(resolved.clone());
                    ReloadOutcome::Updated {
                        generation: self.generation,
                        resolved: Box::new(resolved),
                        changes,
                    }
                } else {
                    self.generation = 1;
                    self.last_good = Some(resolved.clone());
                    ReloadOutcome::Updated {
                        generation: self.generation,
                        resolved: Box::new(resolved),
                        changes: ChangeSet {
                            config: true,
                            permissions: true,
                            extensions: true,
                        },
                    }
                }
            }
            Err(error) => {
                let diagnostic = ReloadDiagnostic {
                    message: error.to_string(),
                };
                self.diagnostic = Some(diagnostic.clone());
                ReloadOutcome::Rejected {
                    generation: self.generation,
                    diagnostic,
                }
            }
        }
    }
}

fn differences(before: &Resolved, after: &Resolved) -> ChangeSet {
    let old = before.config();
    let new = after.config();
    ChangeSet {
        config: old != new,
        permissions: old.permissions != new.permissions
            || before.permission_layers() != after.permission_layers(),
        extensions: old.extensions != new.extensions,
    }
}
/// How the watcher debounces and how many pending batches it retains.
#[derive(Debug, Clone)]
pub struct WatchSettings {
    /// How long the debouncer waits for a burst to settle.
    pub debounce: Duration,
}

impl Default for WatchSettings {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(150),
        }
    }
}

/// One debounced batch of changed paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchBatch {
    paths: Vec<PathBuf>,
}

impl WatchBatch {
    /// The changed paths in sorted order.
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Whether any changed path belongs to an extension catalog
    /// (`tools/`, `plugins/` or `skills/`) or its manifest.
    #[must_use]
    pub fn touches_extensions(&self) -> bool {
        self.paths.iter().any(|path| {
            path.components().any(|component| {
                matches!(
                    component.as_os_str().to_str(),
                    Some("tools" | "plugins" | "skills")
                )
            })
        })
    }
}

/// What one wait on the watcher observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchWait {
    /// A debounced batch arrived.
    Changed(WatchBatch),
    /// The deadline passed with no change.
    Timeout,
    /// The watcher channel closed; the watcher is gone.
    Closed,
}

/// A watcher failure while starting the platform watcher.
#[derive(Debug)]
pub struct WatchError {
    /// The directory that could not be watched, when path-specific.
    pub path: PathBuf,
    /// The platform's message.
    pub message: String,
}

impl std::fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "cannot watch {}: {}",
            self.path.display(),
            self.message
        )
    }
}

impl std::error::Error for WatchError {}

/// A running debounced watcher over the active configuration layer directories.
pub struct ConfigWatcher {
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    sender: SyncSender<()>,
    receiver: Receiver<()>,
    pending: Arc<Mutex<BTreeSet<PathBuf>>>,
    directories: Vec<PathBuf>,
}

impl ConfigWatcher {
    /// Watch every existing layer directory of `layers` (global, ancestors,
    /// workspace and project) plus extension subdirectories inside them.
    ///
    /// # Errors
    ///
    /// Returns [`WatchError`] when the platform watcher or a watch cannot be
    /// created. Missing layer directories are skipped; startup creates the
    /// active ones.
    pub fn start(layers: &Layers, settings: &WatchSettings) -> Result<Self, WatchError> {
        let directories = watch_directories(layers);
        let pending: Arc<Mutex<BTreeSet<PathBuf>>> = Arc::new(Mutex::new(BTreeSet::new()));
        let (sender, receiver) = sync_channel(1);
        let handler = Handler {
            pending: Arc::clone(&pending),
            sender: sender.clone(),
        };
        let mut debouncer =
            new_debouncer(settings.debounce, None, handler).map_err(|error| WatchError {
                path: directories
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(".")),
                message: error.to_string(),
            })?;
        for directory in &directories {
            debouncer
                .watch(directory, RecursiveMode::NonRecursive)
                .map_err(|error| WatchError {
                    path: directory.clone(),
                    message: error.to_string(),
                })?;
        }
        Ok(Self {
            debouncer,
            sender,
            receiver,
            pending,
            directories,
        })
    }

    /// The directories being watched.
    #[must_use]
    pub fn directories(&self) -> &[PathBuf] {
        &self.directories
    }

    /// Block until a batch arrives or `deadline` expires.
    #[must_use]
    pub fn next_batch(&self, deadline: Duration) -> WatchWait {
        match self.receiver.recv_timeout(deadline) {
            Ok(()) => {
                let paths = {
                    let mut pending = self
                        .pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    std::mem::take(&mut *pending).into_iter().collect()
                };
                WatchWait::Changed(WatchBatch { paths })
            }
            Err(RecvTimeoutError::Timeout) => WatchWait::Timeout,
            Err(RecvTimeoutError::Disconnected) => WatchWait::Closed,
        }
    }

    /// Stop watching.
    pub fn stop(self) {
        self.debouncer.stop();
        drop(self.sender);
    }
}

fn watch_directories(layers: &Layers) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let mut push = |directory: &Path| {
        if !directory.is_dir() {
            return;
        }
        let path = directory.to_path_buf();
        if !directories.contains(&path) {
            directories.push(path);
        }
        for extension in ["tools", "plugins", "skills"] {
            let sub = directory.join(extension);
            if sub.is_dir() && !directories.contains(&sub) {
                directories.push(sub);
            }
        }
    };
    if let Some(directory) = layers.global_dir() {
        push(directory);
    }
    for directory in layers.ancestors() {
        push(directory);
    }
    if let Some(directory) = layers.workspace_dir() {
        push(directory);
    }
    if let Some(directory) = layers.project_dir() {
        push(directory);
    }
    directories
}

struct Handler {
    pending: Arc<Mutex<BTreeSet<PathBuf>>>,
    sender: SyncSender<()>,
}

impl DebounceEventHandler for Handler {
    fn handle_event(&mut self, result: DebounceEventResult) {
        let Ok(events) = result else {
            return;
        };
        let mut relevant = false;
        for event in &events {
            if !is_config_event(event) {
                continue;
            }
            relevant = true;
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.extend(event.paths.iter().cloned());
        }
        if relevant {
            let _ = self.sender.try_send(());
        }
    }
}

fn is_config_event(event: &DebouncedEvent) -> bool {
    if matches!(event.kind, notify::EventKind::Other) {
        return false;
    }
    event.paths.iter().any(|path| {
        if path.is_dir() {
            return true;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        std::path::Path::new(name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
            || name == ".gitignore"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn write(path: &Path, text: &str) -> TestResult {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    fn workspace(
        name: &str,
    ) -> Result<(crate::replen_testkit::TempDir, Layers), Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new(name)?;
        let layer = dir.path().join(crate::replen_core::WORKSPACE_MARKER);
        fs::create_dir_all(&layer)?;
        write(
            &layer.join("config.toml"),
            "schema_version = 1\n\n[git]\nhistory = \"merge\"\n",
        )?;
        write(
            &layer.join("permissions.toml"),
            "schema_version = 1\n\n[permissions]\nmode = \"allow\"\nallow = [\"fs.read:src/**\"]\n",
        )?;
        let layers = Layers::new().with_workspace(&layer);
        Ok((dir, layers))
    }

    #[test]
    fn reload_tracks_config_permissions_and_extensions() -> TestResult {
        let (dir, layers) = workspace("reload-changes")?;
        let layer = dir.path().join(crate::replen_core::WORKSPACE_MARKER);
        let mut tracker = ReloadTracker::new();
        let first = tracker.prime(&layers)?;
        assert_eq!(
            first.config().git.history,
            crate::replen_config::History::Merge
        );
        assert_eq!(tracker.generation(), 1);

        write(
            &layer.join("config.toml"),
            "schema_version = 1\n\n[git]\nhistory = \"rebase\"\n",
        )?;
        let ReloadOutcome::Updated {
            generation,
            changes,
            resolved,
        } = tracker.reload(&layers)
        else {
            return Err("config edit was not updated".into());
        };
        assert_eq!(generation, 2);
        assert!(changes.config, "config change must be flagged");
        assert_eq!(
            resolved.config().git.history,
            crate::replen_config::History::Rebase
        );

        write(
            &layer.join("permissions.toml"),
            "schema_version = 1\n\n[permissions]\nmode = \"allow\"\nallow = [\"fs.write:src/**\"]\n",
        )?;
        let ReloadOutcome::Updated { changes, .. } = tracker.reload(&layers) else {
            return Err("permission edit was not updated".into());
        };
        assert!(changes.permissions, "permission change must be flagged");

        write(
            &layer.join("config.toml"),
            "schema_version = 1\n\n[git]\nhistory = \"rebase\"\n\n[extensions.plugins.demo]\nenabled = false\ntargets = [\"tui\"]\n",
        )?;
        let ReloadOutcome::Updated {
            changes, resolved, ..
        } = tracker.reload(&layers)
        else {
            return Err("extension edit was not updated".into());
        };
        assert!(changes.extensions, "extension change must be flagged");
        assert!(!resolved.config().extensions.plugins.is_empty());
        Ok(())
    }

    #[test]
    fn invalid_reload_keeps_last_known_good_and_reports_diagnostic() -> TestResult {
        let (dir, layers) = workspace("reload-invalid")?;
        let layer = dir.path().join(crate::replen_core::WORKSPACE_MARKER);
        let mut tracker = ReloadTracker::new();
        tracker.prime(&layers)?;
        let good = tracker
            .current()
            .ok_or("no current after prime")?
            .config()
            .clone();

        write(&layer.join("config.toml"), "schema_version = 1\n[git\ntypo")?;
        let ReloadOutcome::Rejected {
            generation,
            diagnostic,
        } = tracker.reload(&layers)
        else {
            return Err("malformed TOML must be rejected".into());
        };
        assert_eq!(generation, 1);
        assert!(
            diagnostic.message.contains("config.toml"),
            "diagnostic must name the file: {}",
            diagnostic.message
        );
        assert_eq!(tracker.generation(), 1);
        assert_eq!(
            tracker
                .current()
                .ok_or("last known good was lost")?
                .config(),
            &good,
            "invalid reload must keep last-known-good"
        );
        assert!(tracker.diagnostic().is_some());

        write(
            &layer.join("config.toml"),
            "schema_version = 1\n\n[git]\nhistory = \"squash\"\n",
        )?;
        let ReloadOutcome::Updated { generation, .. } = tracker.reload(&layers) else {
            return Err("fixed config must recover".into());
        };
        assert_eq!(generation, 2);
        assert!(tracker.diagnostic().is_none());
        Ok(())
    }

    #[test]
    fn unchanged_reload_does_not_bump_generation() -> TestResult {
        let (_dir, layers) = workspace("reload-unchanged")?;
        let mut tracker = ReloadTracker::new();
        tracker.prime(&layers)?;
        let outcome = tracker.reload(&layers);
        assert!(matches!(
            outcome,
            ReloadOutcome::Unchanged { generation: 1 }
        ));
        Ok(())
    }

    #[test]
    fn watcher_reports_debounced_config_change() -> TestResult {
        let (dir, layers) = workspace("reload-watch")?;
        let layer = dir.path().join(crate::replen_core::WORKSPACE_MARKER);
        let watcher = ConfigWatcher::start(
            &layers,
            &WatchSettings {
                debounce: Duration::from_millis(50),
            },
        )?;
        assert!(watcher.directories().contains(&layer));
        write(
            &layer.join("config.toml"),
            "schema_version = 1\n\n[git]\nhistory = \"rebase\"\n",
        )?;
        let batch = match watcher.next_batch(Duration::from_secs(10)) {
            WatchWait::Changed(batch) => batch,
            WatchWait::Timeout => return Err("no config change within 10s".into()),
            WatchWait::Closed => return Err("watcher closed".into()),
        };
        assert!(
            batch
                .paths()
                .iter()
                .any(|path| path.ends_with("config.toml")),
            "batch names config.toml: {:?}",
            batch.paths()
        );
        watcher.stop();
        Ok(())
    }
}
