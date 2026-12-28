// SPDX-License-Identifier: MIT OR Apache-2.0
//! Local signed-registry plugin manager: verify, cache, install, update,
//! disable/enable and rollback with atomic directory swaps.
//!
//! State lives under the workspace ignored directory
//! .automata/state/registry/state.json with immutable artifact copies in
//! .automata/state/registry/cache/. Installed plugins land in
//! .automata/plugins/<manifest.name>, which is discovered by the normal plugin
//! catalog. Workspace configuration and permissions are never rewritten by
//! install/update/disable/rollback.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::automation::current_unix_ms;
use crate::registry::{
    RegistryIndex, RegistryPackage, RegistryRequest, RegistryVerifier, RegistryVersion,
};
use crate::{PluginError, PluginManifest};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// State schema identifier.
pub const REGISTRY_STATE_SCHEMA: &str = "automata.registry-state.v1";
/// Maximum retained registry lifecycle audit entries.
pub const REGISTRY_AUDIT_LIMIT: usize = 256;

/// One install/consent lifecycle audit record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryAuditEntry {
    /// Mutation time in Unix milliseconds.
    pub at_ms: u64,
    /// Action name: install, update, disable, enable or rollback.
    pub action: String,
    /// Registry package name.
    pub package: String,
    /// Previous version, when applicable.
    pub from_version: Option<String>,
    /// Resulting version, when applicable.
    pub to_version: Option<String>,
    /// Verified signed digest, when applicable.
    pub digest: Option<String>,
    /// Declared capabilities accepted by the operator action.
    pub capabilities: Vec<String>,
}

/// Persisted manager state for one workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryState {
    /// State schema identifier.
    pub schema: String,
    /// Installed packages keyed by registry package name.
    #[serde(default)]
    pub packages: BTreeMap<String, InstalledPackage>,
    /// Bounded lifecycle audit history (install/consent and state changes).
    #[serde(default)]
    pub audit: Vec<RegistryAuditEntry>,
}

impl Default for RegistryState {
    fn default() -> Self {
        Self {
            schema: REGISTRY_STATE_SCHEMA.to_owned(),
            packages: BTreeMap::new(),
            audit: Vec::new(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_audit(
    state: &mut RegistryState,
    action: &str,
    package: &str,
    from_version: Option<&str>,
    to_version: Option<&str>,
    digest: Option<&str>,
    capabilities: &[String],
) {
    state.audit.push(RegistryAuditEntry {
        at_ms: current_unix_ms(),
        action: action.to_owned(),
        package: package.to_owned(),
        from_version: from_version.map(str::to_owned),
        to_version: to_version.map(str::to_owned),
        digest: digest.map(str::to_owned),
        capabilities: capabilities.to_vec(),
    });
    if state.audit.len() > REGISTRY_AUDIT_LIMIT {
        let excess = state.audit.len() - REGISTRY_AUDIT_LIMIT;
        state.audit.drain(0..excess);
    }
}

fn ensure_manifest_available(
    state: &RegistryState,
    package: &str,
    manifest_name: &str,
) -> Result<(), PluginError> {
    if let Some((other, _)) = state.packages.iter().find(|(name, installed)| {
        name.as_str() != package && installed.manifest_name == manifest_name
    }) {
        return Err(PluginError::Registry(format!(
            "package {package} manifest {manifest_name:?} conflicts with installed package {other}"
        )));
    }
    Ok(())
}

/// One installed package version and its rollback history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPackage {
    /// Currently installed registry version.
    pub version: String,
    /// Signed and verified artifact digest.
    pub digest: String,
    /// Relative cache path holding the immutable artifact tree.
    pub cache: String,
    /// Plugin manifest name, also the directory under .automata/plugins.
    pub manifest_name: String,
    /// Verified declared manifest capabilities.
    pub capabilities: Vec<String>,
    /// Whether the plugin directory is removed from discovery.
    #[serde(default)]
    pub disabled: bool,
    /// Previous versions available to rollback, newest last.
    #[serde(default)]
    pub history: Vec<RegistryHistoryEntry>,
}

/// One cached previous version retained for rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryHistoryEntry {
    /// Registry version string.
    pub version: String,
    /// Signed artifact digest.
    pub digest: String,
    /// Relative cache path.
    pub cache: String,
    /// Plugin manifest name.
    pub manifest_name: String,
    /// Verified manifest capabilities.
    pub capabilities: Vec<String>,
}

/// Preview or result of one manager operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryChange {
    /// Action name: install, update, disable, enable or rollback.
    pub action: String,
    /// Registry package name.
    pub package: String,
    /// Previous version, when updating/disabling/rolling back.
    pub from_version: Option<String>,
    /// Resulting version, when installing/updating/rolling back.
    pub to_version: Option<String>,
    /// Resulting signed digest.
    pub digest: Option<String>,
    /// Plugin manifest name.
    pub manifest_name: Option<String>,
    /// Verified capabilities.
    pub capabilities: Vec<String>,
    /// Whether this was a dry-run preview.
    pub preview: bool,
}

/// Options shared by registry manager operations.
#[derive(Debug, Clone, Copy)]
pub struct RegistryOptions<'a> {
    /// Exact version to install/update, or None for newest installable.
    pub version: Option<&'a str>,
    /// Running host version checked against package compatibility.
    pub host_version: &'a str,
    /// Requested manifest schema version.
    pub manifest_version: u32,
    /// Requested plugin/UI schema version.
    pub schema_version: u32,
}

struct ResolvedArtifact {
    version: RegistryVersion,
    artifact_dir: PathBuf,
    digest: String,
    manifest: PluginManifest,
    capabilities: Vec<String>,
    cache_rel: String,
}

/// Workspace-scoped manager backed by one local index and trust file.
#[derive(Debug, Clone)]
pub struct RegistryManager {
    root: PathBuf,
    index_path: PathBuf,
    trust_path: PathBuf,
}

fn state_dir(root: &Path) -> PathBuf {
    root.join(".automata/state/registry")
}

fn state_path(root: &Path) -> PathBuf {
    state_dir(root).join("state.json")
}

fn plugins_dir(root: &Path) -> PathBuf {
    root.join(".automata/plugins")
}

fn cache_rel_path(package: &str, version: &str, digest: &str) -> String {
    let slug: String = package
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    let short: String = digest.chars().take(12).collect();
    format!(".automata/state/registry/cache/{slug}/{version}-{short}.d")
}

fn temp_sibling(parent: &Path, label: &str) -> PathBuf {
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{label}-{}-{id}.tmp", std::process::id()))
}

fn load_state(root: &Path) -> Result<RegistryState, PluginError> {
    let path = state_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RegistryState::default());
        }
        Err(error) => return Err(PluginError::Io(error)),
    };
    let state: RegistryState = serde_json::from_str(&text)
        .map_err(|error| PluginError::Registry(format!("invalid registry state: {error}")))?;
    if state.schema != REGISTRY_STATE_SCHEMA {
        return Err(PluginError::Registry(format!(
            "unsupported registry state schema {:?}",
            state.schema
        )));
    }
    Ok(state)
}

fn write_state(root: &Path, state: &RegistryState) -> Result<(), PluginError> {
    let dir = state_dir(root);
    fs::create_dir_all(&dir)?;
    let path = state_path(root);
    let temp = temp_sibling(&dir, "state");
    let text = serde_json::to_string_pretty(state)
        .map_err(|error| PluginError::Registry(format!("cannot encode state: {error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.write_all(b"\n")?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&temp, text + "\n")?;
    }
    fs::rename(&temp, &path)?;
    Ok(())
}

/// Compute the canonical BLAKE3 digest of an artifact directory tree.
///
/// Paths are hashed in sorted order with entry kind markers; symlinks and
/// non-regular files are refused.
///
/// # Errors
///
/// Returns a registry error when the tree contains symlinks or cannot be read.
pub fn artifact_tree_digest(directory: &Path) -> Result<String, PluginError> {
    let mut hasher = blake3::Hasher::new();
    hash_tree(directory, directory, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn hash_tree(
    root: &Path,
    directory: &Path,
    hasher: &mut blake3::Hasher,
) -> Result<(), PluginError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let rel_text = relative.to_string_lossy().replace('\\', "/");
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(PluginError::Registry(format!(
                "artifact symlink refused: {rel_text}"
            )));
        }
        if metadata.is_dir() {
            hasher.update(b"D");
            hasher.update(rel_text.as_bytes());
            hasher.update(b"\0");
            hash_tree(root, &path, hasher)?;
        } else if metadata.is_file() {
            let bytes = fs::read(&path)?;
            hasher.update(b"F");
            hasher.update(rel_text.as_bytes());
            hasher.update(b"\0");
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        } else {
            return Err(PluginError::Registry(format!(
                "artifact non-regular file refused: {rel_text}"
            )));
        }
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(destination)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(source)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .ok_or_else(|| PluginError::Registry(String::from("artifact entry without name")))?;
        let target = destination.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(PluginError::Registry(String::from(
                "artifact symlink refused",
            )));
        }
        if metadata.is_dir() {
            copy_tree(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target)?;
        } else {
            return Err(PluginError::Registry(String::from(
                "artifact non-regular file refused",
            )));
        }
    }
    Ok(())
}

fn ensure_cache(
    root: &Path,
    source: &Path,
    cache_rel: &str,
    digest: &str,
) -> Result<PathBuf, PluginError> {
    let cache_dir = root.join(cache_rel);
    if cache_dir.is_dir() {
        let actual = artifact_tree_digest(&cache_dir)?;
        if actual == digest {
            return Ok(cache_dir);
        }
        fs::remove_dir_all(&cache_dir)?;
    }
    let parent = cache_dir
        .parent()
        .ok_or_else(|| PluginError::Registry(String::from("cache path has no parent")))?;
    fs::create_dir_all(parent)?;
    let temp = temp_sibling(parent, "cache");
    copy_tree(source, &temp)?;
    if cache_dir.exists() {
        fs::remove_dir_all(&cache_dir)?;
    }
    fs::rename(&temp, &cache_dir)?;
    Ok(cache_dir)
}

fn swap_plugin_dir(
    root: &Path,
    manifest_name: &str,
    cache_dir: &Path,
) -> Result<Option<PathBuf>, PluginError> {
    let target_root = plugins_dir(root);
    fs::create_dir_all(&target_root)?;
    let target = target_root.join(manifest_name);
    let temp = temp_sibling(&target_root, "install");
    copy_tree(cache_dir, &temp)?;
    let backup = if target.exists() {
        let backup = temp_sibling(&target_root, "backup");
        fs::rename(&target, &backup)?;
        Some(backup)
    } else {
        None
    };
    if let Err(error) = fs::rename(&temp, &target) {
        if let Some(backup) = &backup {
            let _ = fs::rename(backup, &target);
        }
        let _ = fs::remove_dir_all(&temp);
        return Err(PluginError::Io(error));
    }
    Ok(backup)
}

fn restore_backup(root: &Path, manifest_name: &str, backup: Option<&Path>) {
    if let Some(backup) = backup {
        let target = plugins_dir(root).join(manifest_name);
        let _ = fs::remove_dir_all(&target);
        let _ = fs::rename(backup, &target);
    } else {
        let _ = fs::remove_dir_all(plugins_dir(root).join(manifest_name));
    }
}

impl RegistryManager {
    /// Create a manager for one workspace and local registry index/trust pair.
    #[must_use]
    pub fn new(
        root: &Path,
        index_path: impl Into<PathBuf>,
        trust_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            root: root.to_path_buf(),
            index_path: index_path.into(),
            trust_path: trust_path.into(),
        }
    }

    /// Load current installed package state.
    ///
    /// # Errors
    ///
    /// Returns a registry error for unreadable or malformed state.
    pub fn state(&self) -> Result<RegistryState, PluginError> {
        load_state(&self.root)
    }

    /// Verify and describe what install/update would do without writing files.
    ///
    /// # Errors
    ///
    /// Applies the same verification and compatibility refusals as install.
    pub fn preview(
        &self,
        package: &str,
        options: RegistryOptions<'_>,
    ) -> Result<RegistryChange, PluginError> {
        let state = load_state(&self.root)?;
        let resolved = self.resolve_artifact(package, options)?;
        let action = match state.packages.get(package) {
            None => "install",
            Some(current) if current.version == resolved.version.version => "noop",
            Some(_) => "update",
        };
        Ok(RegistryChange {
            action: action.to_owned(),
            package: package.to_owned(),
            from_version: state.packages.get(package).map(|item| item.version.clone()),
            to_version: Some(resolved.version.version.clone()),
            digest: Some(resolved.digest.clone()),
            manifest_name: Some(resolved.manifest.name.clone()),
            capabilities: resolved.capabilities,
            preview: true,
        })
    }

    /// Verify, cache and install a package into `.automata/plugins/<manifest>`.
    ///
    /// # Errors
    ///
    /// Refuses already-installed packages, invalid signatures/digests,
    /// capability escalation, incompatible hosts and malformed artifacts.
    pub fn install(
        &self,
        package: &str,
        options: RegistryOptions<'_>,
    ) -> Result<RegistryChange, PluginError> {
        let mut state = load_state(&self.root)?;
        if state.packages.contains_key(package) {
            return Err(PluginError::Registry(format!(
                "package {package} is already installed; use update"
            )));
        }
        let resolved = self.resolve_artifact(package, options)?;
        ensure_manifest_available(&state, package, &resolved.manifest.name)?;
        let cache_dir = ensure_cache(
            &self.root,
            &resolved.artifact_dir,
            &resolved.cache_rel,
            &resolved.digest,
        )?;
        let backup = swap_plugin_dir(&self.root, &resolved.manifest.name, &cache_dir)?;
        state.packages.insert(
            package.to_owned(),
            InstalledPackage {
                version: resolved.version.version.clone(),
                digest: resolved.digest.clone(),
                cache: resolved.cache_rel.clone(),
                manifest_name: resolved.manifest.name.clone(),
                capabilities: resolved.capabilities.clone(),
                disabled: false,
                history: Vec::new(),
            },
        );
        record_audit(
            &mut state,
            "install",
            package,
            None,
            Some(&resolved.version.version),
            Some(&resolved.digest),
            &resolved.capabilities,
        );
        if let Err(error) = write_state(&self.root, &state) {
            restore_backup(&self.root, &resolved.manifest.name, backup.as_deref());
            return Err(error);
        }
        if let Some(backup) = backup {
            let _ = fs::remove_dir_all(backup);
        }
        Ok(RegistryChange {
            action: String::from("install"),
            package: package.to_owned(),
            from_version: None,
            to_version: Some(resolved.version.version),
            digest: Some(resolved.digest),
            manifest_name: Some(resolved.manifest.name),
            capabilities: resolved.capabilities,
            preview: false,
        })
    }

    /// Verify and atomically update an installed package to a newer version.
    ///
    /// # Errors
    ///
    /// Refuses uninstalled packages, downgrades, same-version updates and any
    /// verification/compatibility refusal; existing installation is preserved.
    pub fn update(
        &self,
        package: &str,
        options: RegistryOptions<'_>,
    ) -> Result<RegistryChange, PluginError> {
        let mut state = load_state(&self.root)?;
        let current =
            state.packages.get(package).cloned().ok_or_else(|| {
                PluginError::Registry(format!("package {package} is not installed"))
            })?;
        let resolved = self.resolve_artifact(package, options)?;
        ensure_manifest_available(&state, package, &resolved.manifest.name)?;
        let old_version = parse_semver(&current.version)?;
        let new_version = parse_semver(&resolved.version.version)?;
        if new_version <= old_version {
            return Err(PluginError::Registry(format!(
                "refusing update {package} {} -> {}; use rollback for downgrade",
                current.version, resolved.version.version
            )));
        }
        let cache_dir = ensure_cache(
            &self.root,
            &resolved.artifact_dir,
            &resolved.cache_rel,
            &resolved.digest,
        )?;
        let backup = swap_plugin_dir(&self.root, &resolved.manifest.name, &cache_dir)?;
        let mut history = current.history.clone();
        history.push(RegistryHistoryEntry {
            version: current.version.clone(),
            digest: current.digest.clone(),
            cache: current.cache.clone(),
            manifest_name: current.manifest_name.clone(),
            capabilities: current.capabilities.clone(),
        });
        state.packages.insert(
            package.to_owned(),
            InstalledPackage {
                version: resolved.version.version.clone(),
                digest: resolved.digest.clone(),
                cache: resolved.cache_rel.clone(),
                manifest_name: resolved.manifest.name.clone(),
                capabilities: resolved.capabilities.clone(),
                disabled: false,
                history,
            },
        );
        record_audit(
            &mut state,
            "update",
            package,
            Some(&current.version),
            Some(&resolved.version.version),
            Some(&resolved.digest),
            &resolved.capabilities,
        );
        if let Err(error) = write_state(&self.root, &state) {
            restore_backup(&self.root, &resolved.manifest.name, backup.as_deref());
            return Err(error);
        }
        if let Some(backup) = backup {
            let _ = fs::remove_dir_all(backup);
        }
        Ok(RegistryChange {
            action: String::from("update"),
            package: package.to_owned(),
            from_version: Some(current.version),
            to_version: Some(resolved.version.version),
            digest: Some(resolved.digest),
            manifest_name: Some(resolved.manifest.name),
            capabilities: resolved.capabilities,
            preview: false,
        })
    }

    /// Disable an installed package by removing it from the discovery root.
    ///
    /// # Errors
    ///
    /// Refuses unknown packages and filesystem failures; state is restored on
    /// failure.
    pub fn disable(&self, package: &str) -> Result<RegistryChange, PluginError> {
        let mut state = load_state(&self.root)?;
        let current =
            state.packages.get(package).cloned().ok_or_else(|| {
                PluginError::Registry(format!("package {package} is not installed"))
            })?;
        if current.disabled {
            return Ok(RegistryChange {
                action: String::from("disable"),
                package: package.to_owned(),
                from_version: Some(current.version),
                to_version: None,
                digest: Some(current.digest),
                manifest_name: Some(current.manifest_name),
                capabilities: current.capabilities,
                preview: false,
            });
        }
        let target = plugins_dir(&self.root).join(&current.manifest_name);
        let trash = temp_sibling(&state_dir(&self.root), "disabled");
        fs::create_dir_all(state_dir(&self.root))?;
        let moved = if target.exists() {
            fs::rename(&target, &trash)?;
            true
        } else {
            false
        };
        if let Some(entry) = state.packages.get_mut(package) {
            entry.disabled = true;
        }
        record_audit(
            &mut state,
            "disable",
            package,
            Some(&current.version),
            None,
            Some(&current.digest),
            &current.capabilities,
        );
        if let Err(error) = write_state(&self.root, &state) {
            if moved {
                let _ = fs::rename(&trash, &target);
            }
            return Err(error);
        }
        if moved {
            let _ = fs::remove_dir_all(&trash);
        }
        Ok(RegistryChange {
            action: String::from("disable"),
            package: package.to_owned(),
            from_version: Some(current.version),
            to_version: None,
            digest: Some(current.digest),
            manifest_name: Some(current.manifest_name),
            capabilities: current.capabilities,
            preview: false,
        })
    }

    /// Re-enable a disabled package from its verified cache copy.
    ///
    /// # Errors
    ///
    /// Refuses unknown/enabled packages and cache digest mismatches.
    pub fn enable(&self, package: &str) -> Result<RegistryChange, PluginError> {
        let mut state = load_state(&self.root)?;
        let current =
            state.packages.get(package).cloned().ok_or_else(|| {
                PluginError::Registry(format!("package {package} is not installed"))
            })?;
        if !current.disabled {
            return Err(PluginError::Registry(format!(
                "package {package} is already enabled"
            )));
        }
        let cache_dir = self.root.join(&current.cache);
        let actual = artifact_tree_digest(&cache_dir)?;
        if actual != current.digest {
            return Err(PluginError::Digest {
                expected: current.digest,
                actual,
            });
        }
        let backup = swap_plugin_dir(&self.root, &current.manifest_name, &cache_dir)?;
        if let Some(entry) = state.packages.get_mut(package) {
            entry.disabled = false;
        }
        record_audit(
            &mut state,
            "enable",
            package,
            None,
            Some(&current.version),
            Some(&current.digest),
            &current.capabilities,
        );
        if let Err(error) = write_state(&self.root, &state) {
            restore_backup(&self.root, &current.manifest_name, backup.as_deref());
            return Err(error);
        }
        if let Some(backup) = backup {
            let _ = fs::remove_dir_all(backup);
        }
        Ok(RegistryChange {
            action: String::from("enable"),
            package: package.to_owned(),
            from_version: None,
            to_version: Some(current.version),
            digest: Some(current.digest),
            manifest_name: Some(current.manifest_name),
            capabilities: current.capabilities,
            preview: false,
        })
    }

    /// Roll back to the most recent previous version from immutable cache.
    ///
    /// # Errors
    ///
    /// Refuses packages without rollback history, revoked/missing registry
    /// versions, cache digest mismatch and filesystem failures.
    pub fn rollback(
        &self,
        package: &str,
        options: RegistryOptions<'_>,
    ) -> Result<RegistryChange, PluginError> {
        let mut state = load_state(&self.root)?;
        let current =
            state.packages.get(package).cloned().ok_or_else(|| {
                PluginError::Registry(format!("package {package} is not installed"))
            })?;
        let previous = current.history.last().cloned().ok_or_else(|| {
            PluginError::Registry(format!("package {package} has no rollback history"))
        })?;
        let previous_cache = self.root.join(&previous.cache);
        let cached_digest = artifact_tree_digest(&previous_cache)?;
        if cached_digest != previous.digest {
            return Err(PluginError::Digest {
                expected: previous.digest,
                actual: cached_digest,
            });
        }
        let rollback_options = RegistryOptions {
            version: Some(&previous.version),
            ..options
        };
        let resolved = self.resolve_artifact(package, rollback_options)?;
        if resolved.digest != previous.digest {
            return Err(PluginError::Digest {
                expected: previous.digest.clone(),
                actual: resolved.digest,
            });
        }
        let cache_dir = ensure_cache(
            &self.root,
            &resolved.artifact_dir,
            &resolved.cache_rel,
            &resolved.digest,
        )?;
        let backup = swap_plugin_dir(&self.root, &resolved.manifest.name, &cache_dir)?;
        let mut history = current.history.clone();
        history.pop();
        state.packages.insert(
            package.to_owned(),
            InstalledPackage {
                version: resolved.version.version.clone(),
                digest: resolved.digest.clone(),
                cache: resolved.cache_rel.clone(),
                manifest_name: resolved.manifest.name.clone(),
                capabilities: resolved.capabilities.clone(),
                disabled: false,
                history,
            },
        );
        record_audit(
            &mut state,
            "rollback",
            package,
            Some(&current.version),
            Some(&resolved.version.version),
            Some(&resolved.digest),
            &resolved.capabilities,
        );
        if let Err(error) = write_state(&self.root, &state) {
            restore_backup(&self.root, &resolved.manifest.name, backup.as_deref());
            return Err(error);
        }
        if let Some(backup) = backup {
            let _ = fs::remove_dir_all(backup);
        }
        Ok(RegistryChange {
            action: String::from("rollback"),
            package: package.to_owned(),
            from_version: Some(current.version),
            to_version: Some(resolved.version.version),
            digest: Some(resolved.digest),
            manifest_name: Some(resolved.manifest.name),
            capabilities: resolved.capabilities,
            preview: false,
        })
    }

    fn resolve_artifact(
        &self,
        package: &str,
        options: RegistryOptions<'_>,
    ) -> Result<ResolvedArtifact, PluginError> {
        let index = RegistryIndex::load(&self.index_path)?;
        let checker = RegistryVerifier::from_trust_file(&self.trust_path)?;
        let selected = checker.verify(
            &index,
            &RegistryRequest {
                package,
                version: options.version,
                host_version: options.host_version,
                manifest_version: options.manifest_version,
                schema_version: options.schema_version,
                artifact: None,
            },
        )?;
        let package_entry = index.package(package)?.clone();
        let version_entry = package_entry
            .versions
            .iter()
            .find(|version| version.version == selected.version)
            .cloned()
            .ok_or_else(|| {
                PluginError::Registry(format!(
                    "{package} selected version {} disappeared",
                    selected.version
                ))
            })?;
        let locator = version_entry.artifact.as_deref().ok_or_else(|| {
            PluginError::Registry(format!(
                "{package}@{} has no local artifact locator",
                version_entry.version
            ))
        })?;
        let relative = safe_relative_path(locator)?;
        let base = self.index_path.parent().unwrap_or_else(|| Path::new("."));
        let artifact_dir = base.join(relative);
        let metadata = fs::symlink_metadata(&artifact_dir)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(PluginError::Registry(format!(
                "artifact locator {locator} is not a directory"
            )));
        }
        let digest = artifact_tree_digest(&artifact_dir)?;
        if digest != version_entry.digest {
            return Err(PluginError::Digest {
                expected: version_entry.digest.clone(),
                actual: digest,
            });
        }
        let manifest = PluginManifest::load(&artifact_dir.join("plugin.toml"))?;
        validate_installable(&manifest, &package_entry, &version_entry)?;
        let capabilities: Vec<String> = manifest.declared_capabilities();
        let cache_rel = cache_rel_path(package, &version_entry.version, &digest);
        Ok(ResolvedArtifact {
            version: version_entry,
            artifact_dir,
            digest,
            manifest,
            capabilities,
            cache_rel,
        })
    }
}

fn parse_semver(text: &str) -> Result<(u64, u64, u64), PluginError> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 3 {
        return Err(PluginError::Registry(format!(
            "version {text:?} must be major.minor.patch"
        )));
    }
    let parse = |part: &str| {
        part.parse::<u64>().map_err(|_| {
            PluginError::Registry(format!("version {text:?} has an invalid numeric part"))
        })
    };
    Ok((parse(parts[0])?, parse(parts[1])?, parse(parts[2])?))
}

fn safe_relative_path(locator: &str) -> Result<PathBuf, PluginError> {
    let path = Path::new(locator);
    if locator.trim().is_empty()
        || locator.chars().any(char::is_control)
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PluginError::Registry(format!(
            "artifact locator {locator:?} must be a relative path without parent segments"
        )));
    }
    Ok(path.to_path_buf())
}

fn safe_manifest_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.chars().any(char::is_control)
        && !name.contains(['/', '\\'])
        && name != "."
        && name != ".."
        && Path::new(name).components().count() == 1
}

fn validate_installable(
    manifest: &PluginManifest,
    package: &RegistryPackage,
    version: &RegistryVersion,
) -> Result<(), PluginError> {
    if !safe_manifest_name(&manifest.name) {
        return Err(PluginError::Registry(format!(
            "manifest plugin name {:?} is not a safe directory name",
            manifest.name
        )));
    }
    let slug = package.name.rsplit_once('/').map_or("", |(_, slug)| slug);
    if manifest.name != slug {
        return Err(PluginError::Registry(format!(
            "manifest plugin name {:?} does not match package namespace slug {slug:?}",
            manifest.name
        )));
    }
    let entry = Path::new(&manifest.entry);
    if entry.is_absolute()
        || entry
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PluginError::Registry(format!(
            "manifest entry {:?} must be a relative path inside the artifact",
            manifest.entry
        )));
    }
    if manifest.manifest_version != version.manifest_version {
        return Err(PluginError::Registry(format!(
            "manifest version {} does not match signed manifest version {}",
            manifest.manifest_version, version.manifest_version
        )));
    }
    let declared: BTreeSet<String> = manifest.declared_capabilities().into_iter().collect();
    let signed: BTreeSet<String> = package.capabilities.iter().cloned().collect();
    if declared != signed {
        return Err(PluginError::Registry(format!(
            "manifest capabilities {declared:?} do not match signed registry capabilities {signed:?}"
        )));
    }
    Ok(())
}
