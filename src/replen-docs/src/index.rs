//! The derived index: one JSON document under the marker's `index/docs/`.
//!
//! ADR-0010 puts this file where the code graph lives - under the marker's
//! `index/`,
//! gitignored, rebuildable from the lockfile - and says nothing durable reads
//! it. It is written with the same discipline as the graph: every document
//! carries a content hash so an unchanged refetch is a no-op and a changed
//! document is visible, and every row carries the version the document came
//! from so a signature cannot be read as authoritative for a version it did not
//! come from.
//!
//! There is no timestamp in this file. A document is stale because its package
//! version differs from the lockfile's pin, not because a clock passed a
//! threshold: the cache rule is a comparison, and a clock here would make the
//! same lockfile produce two different indexes on two machines.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::replen_docs::document::DocEntry;
use crate::replen_docs::error::IndexError;
use crate::replen_docs::lockfile::PackageId;
use crate::replen_docs::status::Status;
use crate::replen_docs::usage::{UsageStatus, UseSite};

/// The schema this crate writes and reads.
pub const SCHEMA: u32 = 2;

/// The directory the dependency index lives in, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate the
/// marker with the rest of the path; the derived index sits inside the graph's
/// own directory.
#[must_use]
pub fn index_dir() -> PathBuf {
    crate::replen_graph::graph_dir().join("docs")
}

/// The index file's name.
pub const INDEX_FILE: &str = "index.json";

/// The index file for a workspace.
#[must_use]
pub fn index_path(workspace_root: impl AsRef<Path>) -> PathBuf {
    workspace_root.as_ref().join(index_dir()).join(INDEX_FILE)
}

/// One indexed symbol: the three facts ADR-0010 makes one row.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub struct DocRow {
    /// The crate-qualified symbol path.
    pub symbol: String,
    /// The declaration text, when the document states one.
    pub signature: Option<String>,
    /// The version the lockfile pins.
    pub pinned_version: String,
    /// The version the document came from.
    pub documented_version: String,
    /// Where this repository uses the symbol, from the code graph.
    pub used_at: Option<UseSite>,
    /// Whether `used_at` is a measured answer or an unmeasured one.
    pub used_at_status: UsageStatus,
    /// `current`, `version-mismatch` or `symbol-absent`.
    pub status: Status,
}

/// One dependency's document, with every row it produced.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DocumentedPackage {
    /// The identity as the lockfile pinned it at ingest time.
    pub package: PackageId,
    /// The version the document came from; equal to `package.version` unless
    /// the source reported another one.
    pub documented_version: String,
    /// The blake3 hash of the document's bytes.
    pub content_hash: String,
    /// The parsed document. This is the cached artifact: a later ingest at the
    /// same pinned identity reuses these entries without a fetch, and rebuilds
    /// `rows` from the current code graph so `used_at` never outlives a move.
    pub entries: Vec<DocEntry>,
    /// The rows, sorted by symbol.
    pub rows: Vec<DocRow>,
}

/// A direct dependency with no document, and the reason.
///
/// The reason is kept rather than dropping the package: "this dependency has no
/// documentation we could fetch, because X" is an answer, and an index with a
/// silent hole is not.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct UnavailablePackage {
    /// The identity as the lockfile pinned it.
    pub package: PackageId,
    /// Why no document was obtained.
    pub reason: String,
}

/// The derived dependency documentation index.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DocIndex {
    /// The schema of this document.
    pub schema: u32,
    /// Every indexed package, sorted by identity.
    pub packages: Vec<DocumentedPackage>,
    /// Every direct dependency with no document, sorted by identity.
    pub unavailable: Vec<UnavailablePackage>,
}

impl Default for DocIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl DocIndex {
    /// An empty index at the current schema.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            schema: SCHEMA,
            packages: Vec::new(),
            unavailable: Vec::new(),
        }
    }

    /// Read the index for a workspace, or an empty one when the file is absent.
    ///
    /// # Errors
    ///
    /// [`IndexError::Read`] when the file exists and cannot be read,
    /// [`IndexError::Json`] when it is not an index, [`IndexError::Schema`] when
    /// it is another schema, and [`IndexError::Duplicate`] when two entries
    /// claim one identity.
    pub fn load(workspace_root: impl AsRef<Path>) -> Result<Self, IndexError> {
        let path = index_path(&workspace_root);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(source) => return Err(IndexError::Read { path, source }),
        };
        let mut index: Self = serde_json::from_slice(&bytes).map_err(|error| IndexError::Json {
            path: path.clone(),
            message: error.to_string(),
        })?;
        if index.schema != SCHEMA {
            return Err(IndexError::Schema {
                path,
                found: index.schema,
                supported: SCHEMA,
            });
        }
        index.validate()?;
        index.normalize();
        Ok(index)
    }

    /// Write the index for a workspace, creating the marker's `index/docs/` if needed.
    ///
    /// # Errors
    ///
    /// [`IndexError::Write`] when the directory or the file cannot be written.
    pub fn save(&self, workspace_root: impl AsRef<Path>) -> Result<(), IndexError> {
        let path = index_path(&workspace_root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| IndexError::Write {
                path: path.clone(),
                source,
            })?;
        }
        let mut normalized = self.clone();
        normalized.normalize();
        let mut rendered =
            serde_json::to_vec_pretty(&normalized).map_err(|error| IndexError::Json {
                path: path.clone(),
                message: error.to_string(),
            })?;
        rendered.push(b'\n');
        std::fs::write(&path, rendered).map_err(|source| IndexError::Write { path, source })
    }

    /// Every indexed package.
    #[must_use]
    pub fn packages(&self) -> &[DocumentedPackage] {
        &self.packages
    }

    /// Every direct dependency with no document.
    #[must_use]
    pub fn unavailable(&self) -> &[UnavailablePackage] {
        &self.unavailable
    }

    /// The indexed document for exactly this identity.
    #[must_use]
    pub fn documented(&self, package: &PackageId) -> Option<&DocumentedPackage> {
        self.packages.iter().find(|entry| &entry.package == package)
    }

    /// Every version of `name` this index holds, indexed or unavailable.
    ///
    /// This is what the staleness rule compares: a version of the same name that
    /// is not the pinned one is a stale entry, whatever its state.
    #[must_use]
    pub fn versions_of(&self, name: &str) -> Vec<PackageId> {
        let versions: BTreeSet<PackageId> = self
            .packages
            .iter()
            .map(|entry| entry.package.clone())
            .chain(self.unavailable.iter().map(|entry| entry.package.clone()))
            .filter(|package| package.name == name)
            .collect();
        versions.into_iter().collect()
    }

    fn validate(&self) -> Result<(), IndexError> {
        let mut seen: BTreeSet<&PackageId> = BTreeSet::new();
        for package in self.packages.iter().map(|entry| &entry.package) {
            if !seen.insert(package) {
                return Err(IndexError::Duplicate {
                    package: package.clone(),
                });
            }
        }
        for package in self.unavailable.iter().map(|entry| &entry.package) {
            if !seen.insert(package) {
                return Err(IndexError::Duplicate {
                    package: package.clone(),
                });
            }
        }
        Ok(())
    }

    /// Sort every list, so two runs over the same facts write the same bytes.
    fn normalize(&mut self) {
        self.packages
            .sort_by(|left, right| left.package.cmp(&right.package));
        for package in &mut self.packages {
            package.entries.sort();
            package.rows.sort();
        }
        self.unavailable
            .sort_by(|left, right| left.package.cmp(&right.package));
    }
}
