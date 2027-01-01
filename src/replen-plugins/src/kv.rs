// SPDX-License-Identifier: MIT OR Apache-2.0
//! Namespaced durable key-value storage for plugin state.
//!
//! Each plugin owns one directory below the workspace state root. Keys and
//! values are bounded, writes use temporary files with atomic rename, and file
//! permissions are owner-only on Unix. Paths are derived only after strict
//! plugin/key name validation, so one plugin cannot address another namespace
//! or escape the root.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use crate::replen_plugins::PluginError;

/// Maximum UTF-8 bytes in one key name.
pub const MAX_KEY_BYTES: usize = 64;
/// Maximum serialized JSON bytes in one value.
pub const MAX_VALUE_BYTES: usize = 16_384;
/// Maximum number of stored keys per plugin.
pub const MAX_KEYS_PER_PLUGIN: usize = 128;

/// Durable per-plugin namespaced KV store.
#[derive(Debug)]
pub struct PluginKvStore {
    root: PathBuf,
    guard: Mutex<()>,
}

impl PluginKvStore {
    /// Create a store rooted at one ignored state directory.
    #[must_use]
    pub const fn new(root: PathBuf) -> Self {
        Self {
            root,
            guard: Mutex::new(()),
        }
    }

    /// Root directory of the KV store.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read one key from a plugin namespace, returning None when absent.
    ///
    /// # Errors
    ///
    /// Refuses invalid plugin/key names and malformed stored JSON.
    pub fn read(&self, plugin: &str, key: &str) -> Result<Option<Value>, PluginError> {
        validate_component(plugin, "plugin")?;
        validate_key(key)?;
        let path = self.key_path(plugin, key);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|error| PluginError::Storage(error.to_string()))?;
        if bytes.len() > MAX_VALUE_BYTES {
            return Err(PluginError::Storage(format!(
                "stored value for {plugin}/{key} exceeds {MAX_VALUE_BYTES} bytes"
            )));
        }
        serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            PluginError::Storage(format!(
                "malformed stored value for {plugin}/{key}: {error}"
            ))
        })
    }

    /// Write one bounded JSON value atomically into a plugin namespace.
    ///
    /// # Errors
    ///
    /// Refuses invalid names, oversized values, namespace quota exhaustion and
    /// filesystem failures.
    pub fn write(&self, plugin: &str, key: &str, value: &Value) -> Result<(), PluginError> {
        validate_component(plugin, "plugin")?;
        validate_key(key)?;
        let encoded =
            serde_json::to_vec(value).map_err(|error| PluginError::Storage(error.to_string()))?;
        if encoded.len() > MAX_VALUE_BYTES {
            return Err(PluginError::Storage(format!(
                "value for {plugin}/{key} is {} bytes; limit is {MAX_VALUE_BYTES}",
                encoded.len()
            )));
        }
        let _guard = self
            .guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = self.namespace_dir(plugin);
        fs::create_dir_all(&dir).map_err(|error| PluginError::Storage(error.to_string()))?;
        set_dir_private(&dir)?;
        let existing = self.list_unlocked(plugin)?.len();
        let path = self.key_path(plugin, key);
        if !path.is_file() && existing >= MAX_KEYS_PER_PLUGIN {
            return Err(PluginError::Storage(format!(
                "plugin {plugin} already stores {existing} keys; limit is {MAX_KEYS_PER_PLUGIN}"
            )));
        }
        let temp = dir.join(format!(".{key}.tmp"));
        let mut file = open_private(&temp)?;
        file.write_all(&encoded)
            .and_then(|()| file.sync_all())
            .map_err(|error| PluginError::Storage(error.to_string()))?;
        drop(file);
        fs::rename(&temp, &path).map_err(|error| PluginError::Storage(error.to_string()))?;
        Ok(())
    }

    /// Delete one key from a plugin namespace. Missing keys are a no-op.
    ///
    /// # Errors
    ///
    /// Refuses invalid plugin/key names and filesystem failures.
    pub fn delete(&self, plugin: &str, key: &str) -> Result<(), PluginError> {
        validate_component(plugin, "plugin")?;
        validate_key(key)?;
        let _guard = self
            .guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.key_path(plugin, key);
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(PluginError::Storage(error.to_string())),
        }
    }

    /// List sorted keys stored by one plugin namespace.
    ///
    /// # Errors
    ///
    /// Refuses invalid plugin names and unreadable namespace directories.
    pub fn list(&self, plugin: &str) -> Result<Vec<String>, PluginError> {
        validate_component(plugin, "plugin")?;
        self.list_unlocked(plugin)
    }

    fn list_unlocked(&self, plugin: &str) -> Result<Vec<String>, PluginError> {
        let dir = self.namespace_dir(plugin);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut keys = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|error| PluginError::Storage(error.to_string()))? {
            let entry = entry.map_err(|error| PluginError::Storage(error.to_string()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.')
                || !std::path::Path::new(name)
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            if let Some(key) = name.strip_suffix(".json") {
                keys.push(key.to_owned());
            }
        }
        keys.sort();
        Ok(keys)
    }

    fn namespace_dir(&self, plugin: &str) -> PathBuf {
        self.root.join(plugin)
    }

    fn key_path(&self, plugin: &str, key: &str) -> PathBuf {
        self.namespace_dir(plugin).join(format!("{key}.json"))
    }
}

fn validate_component(value: &str, label: &str) -> Result<(), PluginError> {
    let valid = !value.is_empty()
        && value.len() <= MAX_KEY_BYTES
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !value.contains("..");
    if valid {
        Ok(())
    } else {
        Err(PluginError::Storage(format!(
            "invalid {label} name `{value}`: use 1..={MAX_KEY_BYTES} safe bytes without '..'"
        )))
    }
}

fn validate_key(key: &str) -> Result<(), PluginError> {
    let valid = !key.is_empty()
        && key.len() <= MAX_KEY_BYTES
        && !matches!(key, "." | "..")
        && !key.contains("..")
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(PluginError::Storage(format!(
            "invalid key `{key}`: use 1..={MAX_KEY_BYTES} safe bytes without '..'"
        )))
    }
}

fn open_private(path: &Path) -> Result<fs::File, PluginError> {
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| PluginError::Storage(error.to_string()))
}

fn set_dir_private(dir: &Path) -> Result<(), PluginError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| PluginError::Storage(error.to_string()))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
