//! The typed refusals the manifest, the lockfile and the registry produce.
//!
//! Every variant is terminal and maps to `schema.invalid` in the closed set of
//! `docs/errors.md`: the same file read twice cannot start working, so the
//! operator has to change it. The runtime action that code prescribes is
//! "return the violation path, not the schema", which is why every variant
//! carries the file it came from and a [`Display`](fmt::Display) that names one
//! thing to fix.
//!
//! # A malformed manifest is refused by file and key
//!
//! `replen-labels` refuses its registry by line because it parses the file itself;
//! this crate reads TOML with the `toml` crate, whose syntax errors already
//! carry a line and a column, so the key is the coordinate that is missing from
//! a parser message and the one an operator needs. [`AddonError::Invalid`]
//! therefore carries the path and the key, spelled the way the author wrote it
//! (`capabilities[2]`, `requires`, `addon.build-log-triage.digest`), so the
//! sentence names the exact place in the exact file.
//!
//! Nothing here is a warning. An addon whose pin disagrees with its bytes is an
//! addon nobody reviewed, and the only cheap moment to refuse it is the moment
//! it is loaded.

use core::fmt;
use std::path::{Path, PathBuf};

use crate::replen_core::{Version, WORKSPACE_MARKER};

use crate::replen_addons::lockfile::State;
use crate::replen_addons::sha256::Digest;

/// The code a refusal carries, from `docs/errors.md`.
pub const CODE: &str = "schema.invalid";

/// Why an addon, a pin or a registry was refused.
#[derive(Debug)]
pub enum AddonError {
    /// A file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A file is not valid TOML.
    Syntax {
        /// The file.
        path: PathBuf,
        /// The parser's message, which carries its own line and column.
        message: String,
    },
    /// A file is valid TOML but does not fit the document shape.
    Invalid {
        /// The file.
        path: PathBuf,
        /// The key, spelled as the author wrote it.
        key: String,
        /// What is wrong, in one clause.
        reason: String,
    },
    /// The manifest targets an addon API version this build cannot honour.
    Api {
        /// The manifest.
        path: PathBuf,
        /// The version it declares.
        found: Version,
        /// The version this build speaks.
        supported: Version,
    },
    /// The manifest names a capability this build does not know.
    UnknownCapability {
        /// The addon, as it names itself.
        addon: String,
        /// The string it asked for.
        capability: String,
        /// The manifest.
        path: PathBuf,
    },
    /// An addon's entry is not a file inside its own directory.
    Entry {
        /// The manifest.
        path: PathBuf,
        /// The entry as declared.
        entry: String,
        /// What is wrong, in one clause.
        reason: String,
    },
    /// A directory under the addons directory holds an addon the lockfile does
    /// not pin.
    Unpinned {
        /// The addon.
        id: String,
        /// The manifest that was found.
        path: PathBuf,
    },
    /// The lockfile pins an addon whose directory is gone.
    Missing {
        /// The addon.
        id: String,
        /// The lockfile.
        path: PathBuf,
    },
    /// The bytes on disk are not the bytes that were pinned.
    DigestMismatch {
        /// The addon.
        id: String,
        /// The manifest that disagrees with the pin.
        path: PathBuf,
        /// What the lockfile says.
        pinned: Digest,
        /// What the files hash to.
        found: Digest,
    },
    /// The manifest's version is not the pinned version.
    VersionDrift {
        /// The addon.
        id: String,
        /// The manifest that disagrees with the pin.
        path: PathBuf,
        /// What the lockfile says.
        pinned: String,
        /// What the manifest says.
        found: String,
    },
    /// A `requires` names an addon that is not installed.
    UnknownRequirement {
        /// The addon that requires it.
        id: String,
        /// The id it requires.
        requires: String,
        /// The manifest.
        path: PathBuf,
    },
    /// A `requires` names an installed addon that is not active.
    RequirementInactive {
        /// The addon that requires it.
        id: String,
        /// The id it requires.
        requires: String,
        /// The state the required addon is in.
        state: State,
        /// The manifest.
        path: PathBuf,
    },
    /// The `requires` edges form a cycle, so there is no load order.
    RequirementCycle {
        /// The addons in the cycle, in id order.
        cycle: Vec<String>,
        /// The lockfile.
        path: PathBuf,
    },
    /// An addon cannot be removed because another one requires it.
    RequiredBy {
        /// The addon to remove.
        id: String,
        /// The addon that requires it.
        by: String,
        /// The lockfile.
        path: PathBuf,
    },
    /// An addon is already installed.
    AlreadyInstalled {
        /// The addon.
        id: String,
        /// The directory that already holds it.
        path: PathBuf,
    },
    /// No installed addon carries this id.
    UnknownAddon {
        /// The id that was asked for.
        id: String,
        /// The lockfile.
        path: PathBuf,
    },
    /// A file could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
}

impl AddonError {
    /// The file the refusal is about.
    #[must_use]
    pub const fn path(&self) -> &PathBuf {
        match self {
            Self::Read { path, .. }
            | Self::Syntax { path, .. }
            | Self::Invalid { path, .. }
            | Self::Api { path, .. }
            | Self::UnknownCapability { path, .. }
            | Self::Entry { path, .. }
            | Self::Unpinned { path, .. }
            | Self::Missing { path, .. }
            | Self::DigestMismatch { path, .. }
            | Self::VersionDrift { path, .. }
            | Self::UnknownRequirement { path, .. }
            | Self::RequirementInactive { path, .. }
            | Self::RequirementCycle { path, .. }
            | Self::RequiredBy { path, .. }
            | Self::AlreadyInstalled { path, .. }
            | Self::UnknownAddon { path, .. }
            | Self::Write { path, .. } => path,
        }
    }

    /// The code from `docs/errors.md`, for a client that branches on a string.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        CODE
    }
}

impl fmt::Display for AddonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } | Self::Write { path, source } => {
                write!(f, "{}: {source}", path.display())
            }
            Self::Syntax { path, message } => write!(f, "{}: {message}", path.display()),
            Self::Invalid { path, key, reason } => {
                write!(f, "{}: key `{key}`: {reason}", path.display())
            }
            Self::Api {
                path,
                found,
                supported,
            } => write_api(f, path, *found, *supported),
            Self::UnknownCapability {
                addon,
                capability,
                path,
            } => write_unknown_capability(f, path, addon, capability),
            Self::Entry {
                path,
                entry,
                reason,
            } => write!(f, "{}: key `entry`: `{entry}` {reason}", path.display()),
            Self::Unpinned { id, path } => write_unpinned(f, path, id),
            Self::Missing { id, path } => write_missing(f, path, id),
            Self::DigestMismatch {
                id,
                path,
                pinned,
                found,
            } => write_digest_mismatch(f, path, id, *pinned, *found),
            Self::VersionDrift {
                id,
                path,
                pinned,
                found,
            } => write_version_drift(f, path, id, pinned, found),
            Self::UnknownRequirement { id, requires, path } => {
                write_unknown_requirement(f, path, id, requires)
            }
            Self::RequirementInactive {
                id,
                requires,
                state,
                path,
            } => write_requirement_inactive(f, path, id, requires, *state),
            Self::RequirementCycle { cycle, path } => write_requirement_cycle(f, path, cycle),
            Self::RequiredBy { id, by, path } => write_required_by(f, path, id, by),
            Self::AlreadyInstalled { id, path } => write_already_installed(f, path, id),
            Self::UnknownAddon { id, path } => {
                write!(f, "{}: no installed addon is named `{id}`", path.display())
            }
        }
    }
}

/// The message for [`AddonError::Api`], which names both versions.
fn write_api(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    found: Version,
    supported: Version,
) -> fmt::Result {
    write!(
        f,
        "{}: key `api`: the manifest targets addon API {found}, and this build speaks \
         {supported}; an addon written for another API is a component whose host \
         functions do not exist",
        path.display()
    )
}

/// The message for [`AddonError::UnknownCapability`], which lists the vocabulary.
fn write_unknown_capability(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    addon: &str,
    capability: &str,
) -> fmt::Result {
    write!(
        f,
        "{}: addon `{addon}` requests capability `{capability}`, which this build does \
         not know; the capabilities are {}",
        path.display(),
        crate::replen_addons::capability::Capability::catalogue()
    )
}

/// The message for [`AddonError::Unpinned`], which names the two ways out.
fn write_unpinned(f: &mut fmt::Formatter<'_>, path: &Path, id: &str) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` is installed and not pinned; an unpinned addon is one nobody \
         reviewed, so add it with `replen addons install` or delete the directory",
        path.display()
    )
}

/// The message for [`AddonError::Missing`], which names what to restore.
fn write_missing(f: &mut fmt::Formatter<'_>, path: &Path, id: &str) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` is pinned and its directory is gone; restore \
         {WORKSPACE_MARKER}/addons/{id}/ or remove the pin",
        path.display()
    )
}

/// The message for [`AddonError::DigestMismatch`], which prints both hashes.
fn write_digest_mismatch(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    id: &str,
    pinned: Digest,
    found: Digest,
) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` hashes to {found} and the lockfile pins {pinned}; the bytes \
         changed after they were pinned, so the pin no longer says what was reviewed",
        path.display()
    )
}

/// The message for [`AddonError::VersionDrift`], which prints both versions.
fn write_version_drift(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    id: &str,
    pinned: &str,
    found: &str,
) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` declares version {found} and the lockfile pins {pinned}",
        path.display()
    )
}

/// The message for [`AddonError::UnknownRequirement`].
fn write_unknown_requirement(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    id: &str,
    requires: &str,
) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` requires `{requires}`, which is not installed; a requirement \
         nothing satisfies is a dependency dropped by a typo",
        path.display()
    )
}

/// The message for [`AddonError::RequirementInactive`], which prints the state.
fn write_requirement_inactive(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    id: &str,
    requires: &str,
    state: State,
) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` requires `{requires}`, which is {state}; enable it, or the \
         requirement is one this build cannot honour",
        path.display()
    )
}

/// The message for [`AddonError::RequirementCycle`], which prints the cycle.
fn write_requirement_cycle(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    cycle: &[String],
) -> fmt::Result {
    write!(
        f,
        "{}: the requirements form a cycle through {}; a cycle has no load order",
        path.display(),
        cycle.join(" -> ")
    )
}

/// The message for [`AddonError::RequiredBy`].
fn write_required_by(f: &mut fmt::Formatter<'_>, path: &Path, id: &str, by: &str) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` cannot be removed while `{by}` requires it",
        path.display()
    )
}

/// The message for [`AddonError::AlreadyInstalled`].
fn write_already_installed(f: &mut fmt::Formatter<'_>, path: &Path, id: &str) -> fmt::Result {
    write!(
        f,
        "{}: addon `{id}` is already installed; remove it first",
        path.display()
    )
}

impl std::error::Error for AddonError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source),
            _ => None,
        }
    }
}
