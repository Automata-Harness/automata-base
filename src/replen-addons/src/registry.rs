//! The registry: what is installed, what is active, and in which order.
//!
//! Loading is one pass and it refuses at the first disagreement:
//!
//! 1. read the registry file - the pins;
//! 2. read every `addons/<id>/addon.toml` under the marker - the declarations;
//! 3. an installed addon with no pin is refused, and a pin with no directory is
//!    refused, so "what is on disk" and "what was reviewed" are the same set;
//! 4. each manifest's version and digest must be the pinned ones;
//! 5. every `requires` must name an installed, active addon, and the edges must
//!    not form a cycle;
//! 6. the load order is computed, never read.
//!
//! # Why a capability is a load failure and not a call-time one
//!
//! A manifest naming a capability this build does not know is refused while the
//! registry is built, naming the addon and the string. The alternative - let it
//! load and discover at first use that the capability is missing - produces an
//! addon that half-works: the part nobody exercised runs, the part that needed
//! the capability fails in the middle of a session with the operator's task
//! half done. Loading is the only moment where refusing costs nothing.
//!
//! The same rule covers every other declaration here, and it is why
//! [`Registry::load`] has no tolerant mode: a mode that returned a partial
//! registry would be the thing this paragraph exists to forbid.
//!
//! # Disabling removes an addon from the grant set
//!
//! [`Registry::granted`] is the union of the *active* addons' capabilities. No
//! consumer crate reads it yet: the permission broker exists (F0.12, closed)
//! and reads no addon capability - `Broker::decide` takes no capability set -
//! and the addon host (`X7.3`) is the caller that will hand this set to it. The
//! callers today are this crate's own tests. What this crate owns is the half
//! that is provable here - a disabled addon contributes nothing to the set and
//! no entry to [`Registry::activation_order`] - so "disabled" is a statement
//! about the session the consumer will be handed, not a flag somebody has to
//! remember to honour. It is not a hiding rule either: `replen addons list` still
//! names the addon, because an operator who cannot see what is installed cannot
//! turn it back on.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_addons::capability::Capability;
use crate::replen_addons::error::AddonError;
use crate::replen_addons::lockfile::{Lockfile, Pin, State, registry_file};
use crate::replen_addons::manifest::{AddonName, Kind, MANIFEST, Manifest};
use crate::replen_addons::sha256::Digest;

/// The directory installed addons live in, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the addons directory.
#[must_use]
pub fn addons_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("addons")
}

/// One installed addon: its declaration, its state and its place in the order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Installed {
    manifest: Manifest,
    state: State,
    order: Option<usize>,
    reason: Option<String>,
}

impl Installed {
    /// The declaration.
    #[must_use]
    pub const fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The name.
    #[must_use]
    pub const fn id(&self) -> &AddonName {
        self.manifest.id()
    }

    /// The version the lockfile pins.
    #[must_use]
    pub fn version(&self) -> &str {
        self.manifest.version()
    }

    /// How it is loaded.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.manifest.kind()
    }

    /// The content hash of its bytes.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.manifest.digest()
    }

    /// What it may ask the broker for.
    #[must_use]
    pub fn capabilities(&self) -> &[Capability] {
        self.manifest.capabilities()
    }

    /// The addons that must load before it.
    #[must_use]
    pub fn requires(&self) -> &[AddonName] {
        self.manifest.requires()
    }

    /// Whether it is part of this session.
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// Its position in the load sequence, when it is loaded at all.
    #[must_use]
    pub const fn order(&self) -> Option<usize> {
        self.order
    }

    /// Why it failed, when it did.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

/// Every addon the workspace has installed, and the pins that vouch for them.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Registry {
    entries: Vec<Installed>,
    lock: Lockfile,
}

impl Registry {
    /// Load the registry of the workspace at `root`.
    ///
    /// A workspace with no registry file and no addons directory has an empty
    /// registry, which is the state of every workspace that has installed
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Read`] when the registry file, the addons directory
    /// or an
    /// addon's entry cannot be read; [`AddonError::Syntax`] when the registry
    /// file or a manifest is not TOML; [`AddonError::Invalid`] when either file
    /// is malformed; [`AddonError::Api`] when a manifest targets an addon API
    /// this build cannot honour; [`AddonError::UnknownCapability`] when a
    /// manifest names a capability this build does not know;
    /// [`AddonError::Entry`] when an entry is not a file inside its addon's
    /// directory; [`AddonError::Unpinned`] when an installed addon has no pin;
    /// [`AddonError::Missing`] when a pin has no directory;
    /// [`AddonError::VersionDrift`] or [`AddonError::DigestMismatch`] when an
    /// addon's bytes are not the pinned ones; and
    /// [`AddonError::UnknownRequirement`] when a requirement names an absent
    /// addon, [`AddonError::RequirementInactive`] when it names an inactive one,
    /// or [`AddonError::RequirementCycle`] when the edges form a cycle.
    pub fn load(root: &Path) -> Result<Self, AddonError> {
        Self::build(root, Lockfile::load(root)?)
    }

    /// The pins, which are also what `install` and `remove` rewrite.
    #[must_use]
    pub const fn lock(&self) -> &Lockfile {
        &self.lock
    }

    /// Every installed addon, in id order.
    pub fn entries(&self) -> impl Iterator<Item = &Installed> {
        self.entries.iter()
    }

    /// How many addons are installed, active or not.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is installed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The addon named `id`.
    #[must_use]
    pub fn get(&self, id: &AddonName) -> Option<&Installed> {
        self.entries.iter().find(|entry| entry.id() == id)
    }

    /// The addon an operator named, when the spelling is a name at all.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&Installed> {
        AddonName::parse(id).ok().and_then(|name| self.get(&name))
    }

    /// The addons that are loaded, in load order.
    ///
    /// The order is a topological sort of the `requires` edges with ties broken
    /// by id, so it is the same on every machine and after every reload. It is
    /// computed here and stored nowhere.
    #[must_use]
    pub fn activation_order(&self) -> Vec<&Installed> {
        let mut active: Vec<&Installed> = self
            .entries
            .iter()
            .filter(|entry| entry.state.is_active() && entry.order.is_some())
            .collect();
        active.sort_by_key(|entry| entry.order);
        active
    }

    /// The capabilities the active addons declare, as one set.
    ///
    /// This is the intersection the harness can compute on its own: a disabled
    /// addon is not here, so disabling one removes its capabilities from the
    /// set that will be handed to the permission broker. No consumer crate reads
    /// it yet - the broker exists (F0.12) and reads no addon capability, and the
    /// addon host (`X7.3`) is the caller that will hand it this set - so what is
    /// true today is the set, not a consumer of it.
    #[must_use]
    pub fn granted(&self) -> BTreeSet<Capability> {
        self.activation_order()
            .into_iter()
            .flat_map(|entry| entry.capabilities().iter().copied())
            .collect()
    }

    /// Copy a vendored addon into the workspace and pin it.
    ///
    /// `source` is a directory holding an `addon.toml` and the entry it names.
    /// The two files are copied into `addons/<id>/` under the marker and the pin
    /// records the digest of what was copied - which is then re-read from the
    /// copy, so the pin vouches for the bytes that are in the tree and not for
    /// the bytes that were offered.
    ///
    /// Nothing is fetched. `source` is a path on this machine, which is what
    /// "vendored" means here; there is no verb that takes a URL, because no
    /// layer fetches code at run time (ADR-0003 rule 3).
    ///
    /// # Errors
    ///
    /// Returns every refusal [`Manifest::load`] makes for the offered manifest,
    /// every refusal [`Registry::load`] makes for the workspace it is installed
    /// into, and every refusal the rebuild for the returned registry makes
    /// after the copy. The install itself adds
    /// [`AddonError::UnknownRequirement`] or
    /// [`AddonError::RequirementInactive`] when a requirement is not installed
    /// and active, [`AddonError::AlreadyInstalled`] when the target directory
    /// already exists, and [`AddonError::Write`] when a parked or rejected
    /// directory cannot be deleted, or the copy or the pin write fails.
    pub fn install(root: &Path, source: &Path) -> Result<Self, AddonError> {
        let offered = Manifest::load(&source.join(MANIFEST))?;
        let id = offered.id().clone();

        // The current registry is loaded first, so an install into a tree that
        // is already inconsistent refuses instead of adding to the mess, and so
        // that a requirement can be checked before anything is written.
        let current = Self::load(root)?;
        for requires in offered.requires() {
            let Some(required) = current.get(requires) else {
                return Err(AddonError::UnknownRequirement {
                    id: id.to_string(),
                    requires: requires.to_string(),
                    path: offered.path().to_path_buf(),
                });
            };
            if !required.state().is_active() {
                return Err(AddonError::RequirementInactive {
                    id: id.to_string(),
                    requires: requires.to_string(),
                    state: required.state(),
                    path: offered.path().to_path_buf(),
                });
            }
        }

        let target = root.join(addons_dir()).join(id.as_str());
        if target.exists() {
            return Err(AddonError::AlreadyInstalled {
                id: id.to_string(),
                path: target,
            });
        }
        // A removal that could not delete its parked directory leaves it beside
        // the registry rather than inside the addons directory, so the tree still
        // loads;
        // installing the same addon again is the moment to collect it, and a
        // collection that fails is reported before anything is copied.
        collect(&parked(root, &id))?;

        if let Err(error) = copy_addon(&offered, source, &target) {
            // A directory no pin vouches for is a refusal on the next load, so
            // the copy is removed. If the removal itself fails, its error is
            // the one reported: the operator cannot act on the original
            // refusal while a broken directory is in the way.
            discard(&target)?;
            return Err(error);
        }

        let mut lock = current.lock().clone();
        lock.insert(Pin::new(
            id,
            offered.version().to_owned(),
            offered.digest(),
            State::Enabled,
            None,
        ));
        match Self::build(root, lock) {
            Ok(registry) => {
                registry.lock.write(root)?;
                Ok(registry)
            }
            Err(error) => {
                // Same rule as above: a directory that no pin vouches for is
                // removed, and a removal that fails is the error worth
                // reporting.
                discard(&target)?;
                Err(error)
            }
        }
    }

    /// Unpin an addon and delete its files.
    ///
    /// Refused while an active addon requires it, because removing it would turn
    /// every dependent into a load failure at the next start with nothing in the
    /// diff to explain why.
    ///
    /// # Errors
    ///
    /// Returns every refusal [`Registry::load`] makes for the workspace;
    /// [`AddonError::UnknownAddon`] when no installed addon carries `id`;
    /// [`AddonError::RequiredBy`] when an active addon requires it; and
    /// [`AddonError::Write`] when a stale or parked directory cannot be
    /// deleted, the directory cannot be moved aside, the pin cannot be written,
    /// or the move back fails after a refused pin write. A cleanup that cannot
    /// delete the parked directory is reported the same way, after the addon is
    /// already removed.
    pub fn remove(root: &Path, id: &str) -> Result<Self, AddonError> {
        let current = Self::load(root)?;
        let path = root.join(registry_file());
        let Some(installed) = current.find(id) else {
            return Err(AddonError::UnknownAddon {
                id: id.to_owned(),
                path,
            });
        };
        let name = installed.id().clone();
        for entry in current.entries() {
            if entry.state().is_active() && entry.requires().contains(&name) {
                return Err(AddonError::RequiredBy {
                    id: name.to_string(),
                    by: entry.id().to_string(),
                    path,
                });
            }
        }

        // The files go before the pin, and they leave by a rename rather than a
        // recursive delete. `remove_dir_all` empties a directory and only then
        // removes it, so a failure part-way - a read-only parent, EBUSY - leaves
        // a directory that declares nothing, which the next load refuses for the
        // whole workspace. A rename is one operation that either happened or did
        // not, and it moves the directory out of the addons directory in the same
        // step,
        // so every failure this call *reports* from here on leaves a tree that
        // loads.
        //
        // That narrows the window to a crash rather than closing it: between the
        // rename and the pin write the pin names a directory that is gone, and
        // `a_pin_without_a_directory_is_refused` shows that state refuses the
        // whole load. A process death in that window is the one state this cannot
        // undo, because nothing is left running to undo it; what it does remove
        // is the refusal an operator reaches by acting on an error this call
        // reported. This is the rule `install` follows from the other direction:
        // never leave a directory that no pin vouches for.
        let directory = root.join(addons_dir()).join(name.as_str());
        let trash = parked(root, &name);
        discard(&trash)?;
        fs::rename(&directory, &trash).map_err(|source| AddonError::Write {
            path: directory.clone(),
            source,
        })?;
        let mut lock = current.lock().clone();
        lock.remove(&name);
        if let Err(error) = lock.write(root) {
            // The pin write is all or nothing, so the file is still the pins it
            // was: put the directory back and the tree is the one this call
            // started with, rather than a pin that names nothing.
            fs::rename(&trash, &directory).map_err(|source| AddonError::Write {
                path: directory.clone(),
                source,
            })?;
            return Err(error);
        }
        // The addon is gone and unpinned; what is left is debris outside
        // the addons directory, and a cleanup that cannot remove it is reported
        // rather
        // than swallowed.
        collect(&trash)?;
        Self::load(root)
    }

    /// Put an addon in another state and write the pin back.
    ///
    /// A `failed` state needs a reason and the other two refuse one, which
    /// [`Pin`] enforces by construction: a reason attached to a healthy addon
    /// is a comment a later reader will take for a diagnosis.
    ///
    /// # Errors
    ///
    /// Returns every refusal [`Registry::load`] makes for the workspace;
    /// [`AddonError::UnknownAddon`] when `id` names no installed addon; the
    /// refusals the rebuild for the returned registry makes for the new state -
    /// in particular [`AddonError::RequirementInactive`] when a dependent's
    /// requirement no longer holds - and [`AddonError::Write`] when the pin
    /// cannot be written.
    pub fn set_state(
        root: &Path,
        id: &str,
        state: State,
        reason: Option<&str>,
    ) -> Result<Self, AddonError> {
        let current = Self::load(root)?;
        let path = root.join(registry_file());
        let Some(installed) = current.find(id) else {
            return Err(AddonError::UnknownAddon {
                id: id.to_owned(),
                path,
            });
        };
        // Defensive: `build` makes one entry per pin, so this branch cannot fire.
        let Some(pin) = current.lock.pin(installed.id()) else {
            return Err(AddonError::UnknownAddon {
                id: id.to_owned(),
                path,
            });
        };
        let mut lock = current.lock.clone();
        lock.insert(pin.with_state(state, reason));
        // Validated before it is written: a state change that would break a
        // dependent's requirement is refused with the file untouched, rather
        // than written and then refused by the next reader.
        let registry = Self::build(root, lock)?;
        registry.lock.write(root)?;
        Ok(registry)
    }

    /// Build a registry from a lockfile and the declarations on disk.
    fn build(root: &Path, lock: Lockfile) -> Result<Self, AddonError> {
        let directory = root.join(addons_dir());
        let registry_path = root.join(registry_file());
        let manifests = discover(&directory)?;

        // Installed and not pinned: an addon nobody reviewed.
        for (id, manifest) in &manifests {
            if lock.pin(id).is_none() {
                return Err(AddonError::Unpinned {
                    id: id.to_string(),
                    path: manifest.path().to_path_buf(),
                });
            }
        }

        // Pinned and not installed, or pinned at bytes that moved.
        for pin in lock.pins() {
            let Some(manifest) = manifests.get(pin.id()) else {
                return Err(AddonError::Missing {
                    id: pin.id().to_string(),
                    path: registry_path,
                });
            };
            if manifest.version() != pin.version() {
                return Err(AddonError::VersionDrift {
                    id: pin.id().to_string(),
                    path: manifest.path().to_path_buf(),
                    pinned: pin.version().to_owned(),
                    found: manifest.version().to_owned(),
                });
            }
            if manifest.digest() != pin.digest() {
                return Err(AddonError::DigestMismatch {
                    id: pin.id().to_string(),
                    path: manifest.path().to_path_buf(),
                    pinned: pin.digest(),
                    found: manifest.digest(),
                });
            }
        }

        let order = load_order(&manifests, &lock, &registry_path)?;
        let mut entries = Vec::with_capacity(lock.len());
        for pin in lock.pins() {
            let Some(manifest) = manifests.get(pin.id()) else {
                return Err(AddonError::Missing {
                    id: pin.id().to_string(),
                    path: registry_path,
                });
            };
            let position = order.iter().position(|id| id == pin.id());
            entries.push(Installed {
                manifest: manifest.clone(),
                state: pin.state(),
                order: if pin.state().is_active() {
                    position
                } else {
                    None
                },
                reason: pin.reason().map(str::to_owned),
            });
        }
        Ok(Self { entries, lock })
    }
}

/// Read every `addons/<id>/addon.toml` under the marker, in file-name order.
///
/// A directory under the addons directory is an addon, so one that declares
/// nothing is refused rather than skipped: a half-copied addon that nothing
/// mentions is exactly the state a silent skip would preserve. A *file* under
/// the addons directory is not an addon and is not read, which is what lets a
/// README live there.
fn discover(directory: &Path) -> Result<BTreeMap<AddonName, Manifest>, AddonError> {
    let mut manifests = BTreeMap::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(manifests),
        Err(source) => {
            return Err(AddonError::Read {
                path: directory.to_path_buf(),
                source,
            });
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| AddonError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest = path.join(MANIFEST);
        if !manifest.is_file() {
            return Err(AddonError::Invalid {
                path: manifest,
                key: String::from(MANIFEST),
                reason: format!(
                    "a directory under {} is an addon, and this one declares \
                     nothing; a directory that was never finished is a half-install nobody \
                     can see",
                    addons_dir().display(),
                ),
            });
        }
        paths.push(manifest);
    }
    paths.sort();

    // Every manifest is read and keyed first, and the folder rule runs after
    // over the whole set. Doing the folder check inside this loop made the
    // duplicate branch unreachable: a directory that declares another id was
    // refused by the folder rule before its duplicate could ever be seen, so
    // every key that reached the map equalled its own unique folder name.
    for path in paths {
        let manifest = Manifest::load(&path)?;
        let id = manifest.id().clone();
        if let Some(existing) = manifests.get(&id) {
            return Err(AddonError::Invalid {
                path,
                key: String::from("id"),
                reason: format!(
                    "two directories declare the addon id `{id}`: {} is the other one",
                    existing.path().display()
                ),
            });
        }
        manifests.insert(id, manifest);
    }

    for (id, manifest) in &manifests {
        let folder = manifest
            .path()
            .parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        if folder != id.as_str() {
            return Err(AddonError::Invalid {
                path: manifest.path().to_path_buf(),
                key: String::from("id"),
                reason: format!(
                    "it is `{id}` but the directory is `{folder}`; discovery reads \
                     {}/<id>/{MANIFEST}, so the two spellings are one fact",
                    addons_dir().display(),
                ),
            });
        }
    }
    Ok(manifests)
}

/// The load order: a topological sort of the `requires` edges, ties by id.
fn load_order(
    manifests: &BTreeMap<AddonName, Manifest>,
    lock: &Lockfile,
    registry_path: &Path,
) -> Result<Vec<AddonName>, AddonError> {
    let active: BTreeSet<AddonName> = lock
        .pins()
        .filter(|pin| pin.state().is_active())
        .map(|pin| pin.id().clone())
        .collect();

    for id in &active {
        let Some(manifest) = manifests.get(id) else {
            continue;
        };
        for requires in manifest.requires() {
            if !manifests.contains_key(requires) {
                return Err(AddonError::UnknownRequirement {
                    id: id.to_string(),
                    requires: requires.to_string(),
                    path: manifest.path().to_path_buf(),
                });
            }
            if !active.contains(requires) {
                let state = lock.pin(requires).map_or(State::Disabled, Pin::state);
                return Err(AddonError::RequirementInactive {
                    id: id.to_string(),
                    requires: requires.to_string(),
                    state,
                    path: manifest.path().to_path_buf(),
                });
            }
        }
    }

    let mut remaining = active;
    let mut placed: BTreeSet<AddonName> = BTreeSet::new();
    let mut ordered: Vec<AddonName> = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        // Every node whose requirements are already placed, in id order: the
        // tie-break is the id, so the order never depends on hash iteration or
        // on the order the directory happened to be read in.
        let ready: Vec<AddonName> = remaining
            .iter()
            .filter(|id| {
                manifests.get(*id).is_none_or(|manifest| {
                    manifest.requires().iter().all(|req| placed.contains(req))
                })
            })
            .map(|id| (*id).clone())
            .collect();
        if ready.is_empty() {
            return Err(AddonError::RequirementCycle {
                cycle: remaining.iter().map(ToString::to_string).collect(),
                path: registry_path.to_path_buf(),
            });
        }
        for id in ready {
            remaining.remove(&id);
            placed.insert(id.clone());
            ordered.push(id);
        }
    }
    Ok(ordered)
}

/// Copy an addon's declaration and its entry into the workspace.
fn copy_addon(offered: &Manifest, source: &Path, target: &Path) -> Result<(), AddonError> {
    fs::create_dir_all(target).map_err(|error| AddonError::Write {
        path: target.to_path_buf(),
        source: error,
    })?;
    for name in [MANIFEST, offered.entry()] {
        let from = source.join(name);
        let to = target.join(name);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| AddonError::Write {
                path: parent.to_path_buf(),
                source: error,
            })?;
        }
        fs::copy(&from, &to).map_err(|error| AddonError::Write {
            path: from,
            source: error,
        })?;
    }
    Ok(())
}

/// Remove an addon's directory, reporting a failure rather than swallowing it.
fn discard(directory: &Path) -> Result<(), AddonError> {
    match fs::remove_dir_all(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(AddonError::Write {
            path: directory.to_path_buf(),
            source,
        }),
    }
}

/// Where a removal parks an addon's directory until its pin is written.
///
/// Outside the addons directory on purpose: a directory there with no pin is a
/// refusal of the whole registry, and parking it one level up is what makes the
/// rename take it out of the registry in the same step.
fn parked(root: &Path, name: &AddonName) -> PathBuf {
    root.join(WORKSPACE_MARKER)
        .join(format!("addons.removing.{name}"))
}

/// Delete a parked directory, saying that the removal itself already happened.
///
/// [`discard`] is for the case where nothing has moved yet, so its error is the
/// failure that stopped the work. Here the pin is already gone and the directory
/// is already out of the addons directory: the registry loads, and the only thing
/// left
/// is garbage. It is still reported - a cleanup nobody hears about is how a disk
/// fills - but with a message that does not read as "the removal failed", because
/// by this point it did not.
fn collect(trash: &Path) -> Result<(), AddonError> {
    match fs::remove_dir_all(trash) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(AddonError::Write {
            path: trash.to_path_buf(),
            source: std::io::Error::new(
                source.kind(),
                format!(
                    "the pin no longer names this directory, so the addon is removed; the \
                     parked directory could not be deleted: {source}"
                ),
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::{Registry, addons_dir};
    use crate::replen_addons::lockfile::State;
    use crate::replen_addons::manifest::AddonName;
    use crate::replen_testkit::TempDir;
    use std::fs;
    use std::path::Path;

    /// A workspace with an empty marker directory, so a test writes only what it
    /// needs.
    fn workspace(label: &str) -> Result<TempDir, Box<dyn std::error::Error>> {
        let root = TempDir::new(label)?;
        fs::create_dir_all(root.path().join(crate::replen_core::WORKSPACE_MARKER))?;
        Ok(root)
    }

    /// A vendored addon under the addons directory, written by hand.
    fn vendor(
        root: &Path,
        id: &str,
        version: &str,
        capabilities: &str,
    ) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        let directory = root.join(addons_dir()).join(id);
        fs::create_dir_all(&directory)?;
        let manifest = format!(
            "id = \"{id}\"\n\
             version = \"{version}\"\n\
             api = \"1.0\"\n\
             kind = \"wasm\"\n\
             entry = \"component.wasm\"\n\
             capabilities = {capabilities}\n"
        );
        fs::write(directory.join("addon.toml"), manifest)?;
        fs::write(directory.join("component.wasm"), b"wasm bytes")?;
        Ok(directory)
    }

    /// Pin an addon the way `install` would, without the copy.
    ///
    /// The digest is computed from the raw bytes rather than from
    /// [`crate::replen_addons::manifest::Manifest`], because a manifest this helper is used to
    /// pin may be one the manifest reader refuses - the capability test pins an
    /// unknown capability so that the refusal it asserts is the capability and
    /// not the pin.
    fn pin(root: &Path, id: &str, version: &str) -> Result<(), Box<dyn std::error::Error>> {
        let directory = root.join(addons_dir()).join(id);
        let text = fs::read_to_string(directory.join("addon.toml"))?;
        let entry = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("entry = "))
            .map(|value| value.trim_matches('"'))
            .ok_or("the manifest declares no entry")?;
        let bytes = fs::read(directory.join(entry))?;
        let mut lock = crate::replen_addons::lockfile::Lockfile::load(root)?;
        lock.insert(crate::replen_addons::lockfile::Pin::new(
            AddonName::parse(id)?,
            version.to_owned(),
            crate::replen_addons::sha256::Digest::of_addon(text.as_bytes(), &bytes),
            State::Enabled,
            None,
        ));
        lock.write(root)?;
        Ok(())
    }

    #[test]
    fn an_empty_workspace_has_an_empty_registry() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-empty")?;
        let registry = Registry::load(root.path())?;
        assert!(registry.is_empty());
        assert!(registry.granted().is_empty());
        Ok(())
    }

    #[test]
    fn capability_refused_at_load_when_undeclared() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-capability")?;
        vendor(
            root.path(),
            "triage",
            "0.1.0",
            "[\"plan:read\", \"plan:reed\"]",
        )?;
        pin(root.path(), "triage", "0.1.0")?;
        // The pin above recomputed the digest, so the manifest is pinned at the
        // bytes that carry the unknown capability: the refusal is the
        // capability and not the pin.
        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an addon with an unknown capability loaded"),
        };
        assert!(message.contains("addon `triage`"), "{message}");
        assert!(message.contains("`plan:reed`"), "{message}");
        Ok(())
    }

    #[test]
    fn an_unpinned_addon_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-unpinned")?;
        vendor(root.path(), "triage", "0.1.0", "[]")?;
        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an unpinned addon loaded"),
        };
        assert!(message.contains("`triage`"), "{message}");
        assert!(message.contains("not pinned"), "{message}");
        Ok(())
    }

    #[test]
    fn a_digest_mismatch_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-digest")?;
        let directory = vendor(root.path(), "triage", "0.1.0", "[]")?;
        pin(root.path(), "triage", "0.1.0")?;
        fs::write(directory.join("component.wasm"), b"other bytes")?;
        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("changed bytes loaded"),
        };
        assert!(message.contains("`triage`"), "{message}");
        assert!(message.contains("lockfile pins"), "{message}");
        Ok(())
    }

    #[test]
    fn a_pin_without_a_directory_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-missing")?;
        vendor(root.path(), "triage", "0.1.0", "[]")?;
        pin(root.path(), "triage", "0.1.0")?;
        fs::remove_dir_all(root.path().join(addons_dir()).join("triage"))?;
        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a pin with no directory loaded"),
        };
        assert!(message.contains("directory is gone"), "{message}");
        Ok(())
    }

    #[test]
    fn a_disabled_addon_leaves_the_grant_set() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-disabled")?;
        vendor(
            root.path(),
            "triage",
            "0.1.0",
            "[\"plan:read\", \"tool:register\"]",
        )?;
        pin(root.path(), "triage", "0.1.0")?;
        let enabled = Registry::load(root.path())?;
        assert_eq!(enabled.granted().len(), 2);
        assert_eq!(enabled.activation_order().len(), 1);

        let disabled = Registry::set_state(root.path(), "triage", State::Disabled, None)?;
        assert_eq!(disabled.len(), 1);
        assert!(disabled.granted().is_empty());
        assert_eq!(disabled.activation_order().len(), 0);
        let Some(entry) = disabled.find("triage") else {
            panic!("the addon disappeared");
        };
        assert_eq!(entry.state(), State::Disabled);
        assert_eq!(entry.order(), None);
        Ok(())
    }

    #[test]
    fn the_load_order_follows_the_requirements() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-order")?;
        vendor(root.path(), "alpha", "0.1.0", "[]")?;
        vendor(root.path(), "beta", "0.1.0", "[]")?;
        // `zulu` requires `alpha`, so it loads after it even though its id sorts
        // last; `beta` requires nothing and sorts before both.
        let zulu = root.path().join(addons_dir()).join("zulu");
        fs::create_dir_all(&zulu)?;
        fs::write(
            zulu.join("addon.toml"),
            "id = \"zulu\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"config\"\n\
             entry = \"settings.toml\"\nrequires = [\"alpha\"]\n",
        )?;
        fs::write(zulu.join("settings.toml"), b"[x]\ny = 1\n")?;
        pin(root.path(), "alpha", "0.1.0")?;
        pin(root.path(), "beta", "0.1.0")?;
        pin(root.path(), "zulu", "0.1.0")?;

        let registry = Registry::load(root.path())?;
        let order: Vec<String> = registry
            .activation_order()
            .into_iter()
            .map(|entry| entry.id().to_string())
            .collect();
        assert_eq!(order, ["alpha", "beta", "zulu"]);
        Ok(())
    }

    #[test]
    fn a_requirement_cycle_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-cycle")?;
        for (id, requires) in [("alpha", "beta"), ("beta", "alpha")] {
            let directory = root.path().join(addons_dir()).join(id);
            fs::create_dir_all(&directory)?;
            fs::write(
                directory.join("addon.toml"),
                format!(
                    "id = \"{id}\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"config\"\n\
                     entry = \"settings.toml\"\nrequires = [\"{requires}\"]\n"
                ),
            )?;
            fs::write(directory.join("settings.toml"), b"")?;
        }
        pin(root.path(), "alpha", "0.1.0")?;
        pin(root.path(), "beta", "0.1.0")?;
        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a cycle loaded"),
        };
        assert!(message.contains("cycle"), "{message}");
        assert!(message.contains("alpha"), "{message}");
        Ok(())
    }

    #[test]
    fn a_requirement_on_a_disabled_addon_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-inactive")?;
        vendor(root.path(), "alpha", "0.1.0", "[]")?;
        let dependent = root.path().join(addons_dir()).join("zulu");
        fs::create_dir_all(&dependent)?;
        fs::write(
            dependent.join("addon.toml"),
            "id = \"zulu\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"config\"\n\
             entry = \"settings.toml\"\nrequires = [\"alpha\"]\n",
        )?;
        fs::write(dependent.join("settings.toml"), b"")?;
        pin(root.path(), "alpha", "0.1.0")?;
        pin(root.path(), "zulu", "0.1.0")?;

        let registry = Registry::load(root.path())?;
        let Some(name) = registry.find("alpha") else {
            panic!("alpha is missing");
        };
        let id = name.id().clone();
        let mut lock = registry.lock().clone();
        let Some(pin) = lock.pin(&id) else {
            panic!("the pin is missing");
        };
        lock.insert(pin.with_state(State::Disabled, None));
        lock.write(root.path())?;

        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a requirement on a disabled addon loaded"),
        };
        assert!(message.contains("`zulu` requires `alpha`"), "{message}");
        Ok(())
    }

    #[test]
    fn removing_an_addon_a_dependent_requires_is_refused() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = workspace("addons-remove")?;
        vendor(root.path(), "alpha", "0.1.0", "[]")?;
        let dependent = root.path().join(addons_dir()).join("zulu");
        fs::create_dir_all(&dependent)?;
        fs::write(
            dependent.join("addon.toml"),
            "id = \"zulu\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"config\"\n\
             entry = \"settings.toml\"\nrequires = [\"alpha\"]\n",
        )?;
        fs::write(dependent.join("settings.toml"), b"")?;
        pin(root.path(), "alpha", "0.1.0")?;
        pin(root.path(), "zulu", "0.1.0")?;

        let error = Registry::remove(root.path(), "alpha");
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a required addon was removed"),
        };
        assert!(message.contains("`zulu` requires it"), "{message}");

        let registry = Registry::remove(root.path(), "zulu")?;
        assert_eq!(registry.len(), 1);
        assert!(!root.path().join(addons_dir()).join("zulu").exists());
        // The parked directory was collected, not left beside the registry.
        let parked_zulu = root
            .path()
            .join(crate::replen_core::WORKSPACE_MARKER)
            .join("addons.removing.zulu");
        assert!(!parked_zulu.exists());
        Ok(())
    }

    #[test]
    fn installing_over_a_parked_removal_collects_it() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-install-parked")?;
        // A removal whose parked directory could not be deleted leaves it here.
        // It sits outside the addons directory, so the registry still loads, and
        // the next install of the same addon is the moment it is collected rather
        // than a directory that stays in the tree forever.
        let parked = root
            .path()
            .join(crate::replen_core::WORKSPACE_MARKER)
            .join("addons.removing.triage");
        fs::create_dir_all(&parked)?;
        fs::write(parked.join("stale.wasm"), b"bytes the pin never named")?;

        let offered = TempDir::new("addons-offered-parked")?;
        fs::write(
            offered.path().join("addon.toml"),
            "id = \"triage\"\nversion = \"0.2.0\"\napi = \"1.0\"\nkind = \"config\"\n\
             entry = \"settings.toml\"\n",
        )?;
        fs::write(offered.path().join("settings.toml"), b"[x]\ny = 1\n")?;

        let registry = Registry::install(root.path(), offered.path())?;
        assert_eq!(registry.len(), 1);
        assert!(!parked.exists(), "the parked removal outlived the install");
        Ok(())
    }

    #[test]
    fn two_directories_declaring_one_id_are_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-duplicate")?;
        // `other` sorts first, so it is the directory inserted; `triage` then
        // collides with it. Neither directory name matches the id it declares,
        // and the duplicate is still the refusal the operator gets, because it
        // is the pair that disagrees rather than one directory that does.
        vendor(root.path(), "triage", "0.1.0", "[]")?;
        let other = root.path().join(addons_dir()).join("other");
        fs::create_dir_all(&other)?;
        fs::write(
            other.join("addon.toml"),
            "id = \"triage\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
             entry = \"component.wasm\"\n",
        )?;
        fs::write(other.join("component.wasm"), b"other bytes")?;

        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("two directories declaring one id loaded"),
        };
        assert!(
            message.contains("two directories declare the addon id `triage`"),
            "{message}"
        );
        assert!(message.contains("other"), "{message}");
        Ok(())
    }

    #[test]
    fn a_failed_discard_leaves_the_pin_in_place() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;

        let root = workspace("addons-remove-failure")?;
        vendor(root.path(), "triage", "0.1.0", "[]")?;
        pin(root.path(), "triage", "0.1.0")?;

        // the addons directory is the directory the removal has to write to, so a
        // read-only one refuses it before anything moved.
        let addons = root.path().join(addons_dir());
        fs::set_permissions(&addons, fs::Permissions::from_mode(0o555))?;
        let error = Registry::remove(root.path(), "triage");
        fs::set_permissions(&addons, fs::Permissions::from_mode(0o755))?;

        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a removal that could not move the files reported success"),
        };
        assert!(message.contains("triage"), "{message}");

        // Neither half moved: the files are all there and the pin is still in
        // the file, so the next load is a working registry and not an unpinned
        // addon or a directory that declares nothing - both of which refuse the
        // whole workspace.
        assert!(addons.join("triage/addon.toml").is_file());
        assert!(addons.join("triage/component.wasm").is_file());
        let registry = Registry::load(root.path())?;
        assert_eq!(registry.len(), 1);
        assert!(registry.lock().pin(&AddonName::parse("triage")?).is_some());
        Ok(())
    }

    #[test]
    fn a_directory_that_declares_another_id_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-folder-name")?;
        let other = root.path().join(addons_dir()).join("other");
        fs::create_dir_all(&other)?;
        fs::write(
            other.join("addon.toml"),
            "id = \"triage\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
             entry = \"component.wasm\"\n",
        )?;
        fs::write(other.join("component.wasm"), b"wasm bytes")?;

        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a directory named `other` declaring `triage` loaded"),
        };
        assert!(
            message.contains("it is `triage` but the directory is `other`"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn install_copies_and_pins() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-install")?;
        let offered = TempDir::new("addons-offered")?;
        fs::write(
            offered.path().join("addon.toml"),
            "id = \"triage\"\nversion = \"0.2.0\"\napi = \"1.0\"\nkind = \"config\"\n\
             entry = \"settings.toml\"\ncapabilities = [\"plan:read\"]\n",
        )?;
        fs::write(offered.path().join("settings.toml"), b"[x]\ny = 1\n")?;

        let registry = Registry::install(root.path(), offered.path())?;
        assert_eq!(registry.len(), 1);
        let Some(entry) = registry.find("triage") else {
            panic!("the addon was not installed");
        };
        assert_eq!(entry.version(), "0.2.0");
        assert_eq!(entry.order(), Some(0));
        assert!(
            root.path()
                .join(addons_dir())
                .join("triage/addon.toml")
                .is_file()
        );

        // Loading again from the tree gives the same registry, which is the
        // property the lockfile exists for.
        assert_eq!(Registry::load(root.path())?, registry);
        // A second install of the same id is refused rather than overwritten.
        assert!(Registry::install(root.path(), offered.path()).is_err());
        Ok(())
    }

    #[test]
    fn an_installed_addon_must_match_its_pin() -> Result<(), Box<dyn std::error::Error>> {
        let root = workspace("addons-version")?;
        let directory = vendor(root.path(), "triage", "0.1.0", "[]")?;
        pin(root.path(), "triage", "0.1.0")?;
        // A version bump is a changed manifest, so the digest moves first; the
        // test pins the new bytes and keeps the old version to reach the
        // version check itself.
        fs::write(
            directory.join("addon.toml"),
            "id = \"triage\"\nversion = \"0.2.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
             entry = \"component.wasm\"\n",
        )?;
        let manifest =
            crate::replen_addons::manifest::Manifest::load(&directory.join("addon.toml"))?;
        let mut lock = crate::replen_addons::lockfile::Lockfile::load(root.path())?;
        let Some(name) = AddonName::parse("triage").ok() else {
            panic!("the name is invalid");
        };
        let Some(existing) = lock.pin(&name) else {
            panic!("the pin is missing");
        };
        lock.insert(crate::replen_addons::lockfile::Pin::new(
            name.clone(),
            existing.version().to_owned(),
            manifest.digest(),
            State::Enabled,
            None,
        ));
        lock.write(root.path())?;

        let error = Registry::load(root.path());
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a version drift loaded"),
        };
        assert!(message.contains("declares version 0.2.0"), "{message}");
        assert!(message.contains("pins 0.1.0"), "{message}");
        Ok(())
    }
}
