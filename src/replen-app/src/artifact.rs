//! Where an adapter's bytes go, and why they never travel in a frame.
//!
//! `SPEC.md` section 6 mechanism 4 is the rule and this module is its second
//! home: a reply carries a digest and a path, and the caller reads the slice it
//! needs. A screenshot of a 4K desktop is 8 MiB; a frame is capped at 1 MiB and a
//! model turn is the wrong place to spend it. So an observation is a
//! [`crate::replen_proto::app::Artifact`] - kind, path, digest, bytes, media - and there
//! is no member a payload could travel in.
//!
//! # Two containment rules, and both are refusals
//!
//! - **The name is one component.** A name carrying `/`, `..` or a NUL is
//!   refused rather than normalised: an adapter that could name `../../.git/config`
//!   would make the artifact store a write primitive for the whole workspace.
//! - **The file lands inside the workspace.** The store keeps the workspace root
//!   it was built with and refuses a path that would escape it, so the `path` an
//!   artifact carries is always workspace-relative and a caller can resolve it
//!   against the same root.
//!
//! The digest is blake3, the same hash the tree uses for a file's content: a
//! digest a caller can collide is not a trust boundary, and an FNV change signal
//! would let two different screenshots carry one name.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::replen_proto::app::Artifact;

/// Why an artifact could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactError {
    /// The name is not one path component.
    InvalidName {
        /// The name the adapter asked for.
        name: String,
    },
    /// The artifact directory is not inside the workspace root.
    Outside {
        /// The path that escaped.
        path: PathBuf,
    },
    /// The file could not be written.
    Write {
        /// The path.
        path: PathBuf,
        /// The operating system's own words.
        reason: String,
    },
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName { name } => write!(
                formatter,
                "`{name}` is not one file name: an artifact names a single component"
            ),
            Self::Outside { path } => write!(
                formatter,
                "{} is outside the workspace, so an artifact may not be written there",
                path.display()
            ),
            Self::Write { path, reason } => {
                write!(formatter, "cannot write {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for ArtifactError {}

/// The directory an adapter writes its bytes to.
///
/// The workspace root is the trust anchor: an artifact's `path` is relative to
/// it, so a client and the daemon resolve the same name against the same
/// directory.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    workspace: PathBuf,
    root: PathBuf,
}

impl ArtifactStore {
    /// A store at `root`, which must be inside `workspace`.
    ///
    /// # Errors
    ///
    /// [`ArtifactError::Outside`] when `root` is not a descendant of
    /// `workspace`.
    pub fn new(
        workspace: impl Into<PathBuf>,
        root: impl Into<PathBuf>,
    ) -> Result<Self, ArtifactError> {
        let workspace = workspace.into();
        let root = root.into();
        if !root.starts_with(&workspace) {
            return Err(ArtifactError::Outside { path: root });
        }
        Ok(Self { workspace, root })
    }

    /// The directory the bytes land in.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Write one artifact and answer its path, digest and length.
    ///
    /// `name` is one file name. The media type is the adapter's, because only the
    /// adapter knows whether it produced a PNG, a JSON tree or a trace.
    ///
    /// # Errors
    ///
    /// [`ArtifactError::InvalidName`] when `name` is not a single component, and
    /// [`ArtifactError::Write`] when the directory or the file cannot be written.
    pub fn write(
        &self,
        kind: &str,
        name: &str,
        media: &str,
        bytes: &[u8],
    ) -> Result<Artifact, ArtifactError> {
        require_single_component(name)?;
        std::fs::create_dir_all(&self.root).map_err(|error| ArtifactError::Write {
            path: self.root.clone(),
            reason: error.to_string(),
        })?;
        let path = self.root.join(name);
        // The join cannot escape after `require_single_component`, and the
        // check is repeated against the resolved path so a future refactor of
        // the name rule cannot turn this into a write primitive.
        if !path.starts_with(&self.workspace) {
            return Err(ArtifactError::Outside { path });
        }
        std::fs::write(&path, bytes).map_err(|error| ArtifactError::Write {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        let relative = path
            .strip_prefix(&self.workspace)
            .map_err(|_| ArtifactError::Outside { path: path.clone() })?;
        Ok(Artifact {
            kind: kind.to_owned(),
            path: relative.to_string_lossy().replace('\\', "/"),
            digest: blake3::hash(bytes).to_hex().to_string(),
            bytes: bytes.len() as u64,
            media: media.to_owned(),
        })
    }
}

/// Refuse a name that is not exactly one path component.
fn require_single_component(name: &str) -> Result<(), ArtifactError> {
    let invalid = name.is_empty()
        || name.contains('\0')
        || name.contains('/')
        || name.contains('\\')
        || Path::new(name)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)));
    if invalid {
        return Err(ArtifactError::InvalidName {
            name: name.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::WORKSPACE_MARKER;

    fn store() -> Result<(crate::replen_testkit::TempDir, ArtifactStore), Box<dyn std::error::Error>>
    {
        let workspace = crate::replen_testkit::TempDir::new("app-artifact")?;
        let root = workspace
            .path()
            .join(WORKSPACE_MARKER)
            .join("out")
            .join("app");
        let store = ArtifactStore::new(workspace.path(), root)?;
        Ok((workspace, store))
    }

    #[test]
    fn an_artifact_is_a_path_a_digest_and_a_length() -> Result<(), Box<dyn std::error::Error>> {
        let (workspace, store) = store()?;
        let artifact = store.write("screenshot", "desktop-1.png", "image/png", b"pixels")?;
        assert_eq!(artifact.kind, "screenshot");
        assert_eq!(artifact.bytes, 6);
        assert_eq!(artifact.media, "image/png");
        assert_eq!(
            artifact.digest,
            blake3::hash(b"pixels").to_hex().to_string()
        );
        assert!(
            !artifact.path.starts_with('/'),
            "the path is workspace-relative: {}",
            artifact.path
        );
        let on_disk = workspace.path().join(&artifact.path);
        assert_eq!(std::fs::read(on_disk)?, b"pixels");
        Ok(())
    }

    #[test]
    fn the_same_bytes_carry_the_same_digest_and_different_bytes_do_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_workspace, store) = store()?;
        let first = store.write("screenshot", "a.png", "image/png", b"one")?;
        let second = store.write("screenshot", "b.png", "image/png", b"one")?;
        let third = store.write("screenshot", "c.png", "image/png", b"two")?;
        assert_eq!(first.digest, second.digest);
        assert_ne!(first.digest, third.digest);
        Ok(())
    }

    #[test]
    fn a_name_that_is_a_path_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let (_workspace, store) = store()?;
        for name in ["../escape.png", "a/b.png", "", ".", ".."] {
            let error = store.write("screenshot", name, "image/png", b"x");
            assert!(
                matches!(error, Err(ArtifactError::InvalidName { .. })),
                "`{name}` was accepted: {error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_root_outside_the_workspace_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = crate::replen_testkit::TempDir::new("app-artifact-outside")?;
        let error = ArtifactStore::new(workspace.path().join("inside"), "/tmp/elsewhere");
        assert!(matches!(error, Err(ArtifactError::Outside { .. })));
        Ok(())
    }
}
