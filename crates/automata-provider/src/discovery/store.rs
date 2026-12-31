//! The per-machine model profile store.
//!
//! Measured facts belong to the person and the endpoint, not to one workspace:
//! the same endpoint and model is measured once and reused by every workspace.
//! The store lives under `$XDG_STATE_HOME/automata/models` (default
//! `~/.local/state/automata/models`), with `AUTOMATA_STATE_DIR` honoured for
//! test isolation. Writes are locked and atomic, the directory is 0700 and the
//! file is 0600. A profile never carries a credential or an auth header.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{DiscoveryError, ModelProfile, PROFILE_SCHEMA};

const STORE_FILE: &str = "profiles.json";
const LOCK_FILE: &str = "profiles.lock";

/// The machine-scoped automata state root.
///
/// Precedence: `AUTOMATA_STATE_DIR`, then `$XDG_STATE_HOME/automata`, then
/// `$HOME/.local/state/automata`. Relative values are ignored, as the XDG
/// rules require.
#[must_use]
pub fn machine_state_root() -> Option<PathBuf> {
    machine_state_root_in(
        std::env::var_os("AUTOMATA_STATE_DIR").as_deref(),
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// The same rule with its environment passed in, so it is testable.
#[must_use]
pub fn machine_state_root_in(
    automata_state_dir: Option<&std::ffi::OsStr>,
    xdg_state_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = automata_state_dir {
        let path = PathBuf::from(dir);
        if path.is_absolute() {
            return Some(path);
        }
    }
    if let Some(xdg) = xdg_state_home {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Some(path.join("automata"));
        }
    }
    home.map(|home| PathBuf::from(home).join(".local/state/automata"))
}

/// The machine-scoped model profile directory.
#[must_use]
pub fn machine_model_dir() -> Option<PathBuf> {
    machine_state_root().map(|root| root.join("models"))
}

/// The on-disk profile book.
#[derive(Debug, Serialize, Deserialize)]
struct ProfileBook {
    schema: u32,
    profiles: Vec<ModelProfile>,
}

/// One profile store directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelStore {
    dir: PathBuf,
}

impl ModelStore {
    /// A store rooted at `dir`.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The default machine-scoped store, or `None` when no state root is known.
    pub fn default_store() -> Option<Self> {
        machine_model_dir().map(Self::at)
    }

    /// The directory the store owns.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Load every current profile.
    ///
    /// A missing file is an empty store. A stale schema is ignored, not
    /// migrated: the fact model changed and old records are re-discovered.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Store`] when the file exists but cannot be read or
    /// parsed.
    pub fn load(&self) -> Result<Vec<ModelProfile>, DiscoveryError> {
        let path = self.dir.join(STORE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(DiscoveryError::Store(format!(
                    "{}: {error}",
                    path.display()
                )));
            }
        };
        let book: ProfileBook = serde_json::from_str(&text)
            .map_err(|error| DiscoveryError::Store(format!("{}: {error}", path.display())))?;
        if book.schema != PROFILE_SCHEMA {
            return Ok(Vec::new());
        }
        Ok(book
            .profiles
            .into_iter()
            .filter(ModelProfile::is_current)
            .collect())
    }

    /// Look up one profile by provider, base URL and model.
    ///
    /// # Errors
    ///
    /// Whatever [`ModelStore::load`] returns.
    pub fn get(
        &self,
        provider: &str,
        base_url: &str,
        model: &str,
    ) -> Result<Option<ModelProfile>, DiscoveryError> {
        Ok(self
            .load()?
            .into_iter()
            .find(|profile| profile.same_key(provider, base_url, model)))
    }

    /// Insert or replace one profile.
    ///
    /// The write holds an exclusive lock on the store's lock file and replaces
    /// the book by atomic rename, so concurrent probes cannot corrupt it.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Store`] when the directory, lock or file cannot be
    /// created or written.
    pub fn save(&self, profile: &ModelProfile) -> Result<(), DiscoveryError> {
        fs::create_dir_all(&self.dir)
            .map_err(|error| DiscoveryError::Store(format!("{}: {error}", self.dir.display())))?;
        set_dir_mode(&self.dir);
        let lock_path = self.dir.join(LOCK_FILE);
        let lock_guard = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| DiscoveryError::Store(format!("lock: {error}")))?;
        set_file_mode(&lock_path);
        lock_guard
            .lock()
            .map_err(|error| DiscoveryError::Store(format!("lock: {error}")))?;
        let mut profiles = self.load()?;
        profiles.retain(|existing| {
            !(existing.provider == profile.provider
                && existing.base_url == profile.base_url
                && existing.model == profile.model)
        });
        profiles.push(profile.clone());
        profiles.sort_by(|left, right| {
            (&left.provider, &left.base_url, &left.model).cmp(&(
                &right.provider,
                &right.base_url,
                &right.model,
            ))
        });
        let book = ProfileBook {
            schema: PROFILE_SCHEMA,
            profiles,
        };
        let bytes = serde_json::to_vec_pretty(&book)
            .map_err(|error| DiscoveryError::Store(error.to_string()))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let temp = self
            .dir
            .join(format!(".{STORE_FILE}.{}.{stamp}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|error| DiscoveryError::Store(format!("{}: {error}", temp.display())))?;
        file.write_all(&bytes)
            .map_err(|error| DiscoveryError::Store(error.to_string()))?;
        file.sync_all()
            .map_err(|error| DiscoveryError::Store(error.to_string()))?;
        set_file_mode(&temp);
        drop(file);
        fs::rename(&temp, self.dir.join(STORE_FILE))
            .map_err(|error| DiscoveryError::Store(format!("rename: {error}")))?;
        Ok(())
    }

    /// Remove one profile, if present.
    ///
    /// # Errors
    ///
    /// Whatever [`ModelStore::save`] or [`ModelStore::load`] returns.
    pub fn remove(
        &self,
        provider: &str,
        base_url: &str,
        model: &str,
    ) -> Result<bool, DiscoveryError> {
        let mut profiles = self.load()?;
        let before = profiles.len();
        profiles.retain(|profile| !profile.same_key(provider, base_url, model));
        if profiles.len() == before {
            return Ok(false);
        }
        fs::create_dir_all(&self.dir)
            .map_err(|error| DiscoveryError::Store(format!("{}: {error}", self.dir.display())))?;
        let lock_path = self.dir.join(LOCK_FILE);
        let lock_guard = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| DiscoveryError::Store(format!("lock: {error}")))?;
        set_file_mode(&lock_path);
        lock_guard
            .lock()
            .map_err(|error| DiscoveryError::Store(format!("lock: {error}")))?;
        let book = ProfileBook {
            schema: PROFILE_SCHEMA,
            profiles,
        };
        let bytes = serde_json::to_vec_pretty(&book)
            .map_err(|error| DiscoveryError::Store(error.to_string()))?;
        let temp = self
            .dir
            .join(format!("{STORE_FILE}.tmp.{}", std::process::id()));
        fs::write(&temp, bytes)
            .map_err(|error| DiscoveryError::Store(format!("{}: {error}", temp.display())))?;
        set_file_mode(&temp);
        fs::rename(&temp, self.dir.join(STORE_FILE))
            .map_err(|error| DiscoveryError::Store(format!("rename: {error}")))?;
        Ok(true)
    }
}

#[cfg(unix)]
fn set_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path) {}

#[cfg(unix)]
fn set_file_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_file_mode(_path: &Path) {}
