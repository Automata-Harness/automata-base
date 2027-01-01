//! The export: the plan as a TOML document a reviewer reads in a diff.
//!
//! `plans/<name>.toml` under the marker is the plan's face in git. The
//! in-memory plan is the working copy, the events are the history, and this file
//! is what a human reviews: a wave of items changing state is a diff, and a diff
//! is reviewable in a way that a database row is not.
//!
//! # What the document holds, and what it deliberately does not
//!
//! It holds the declaration: identity, name, budget ceiling and every item with
//! every field. It does **not** hold anything derived - no wave number, no
//! readiness, no ready set. Exporting a derived answer would be exporting a
//! cache, and a cache in git is a cache somebody will read as an authority. The
//! waves are one function call away ([`crate::replen_plan::Plan::waves`]) and are always
//! right; a stored wave would be right until a dependency changed.
//!
//! # Round-trip
//!
//! [`Plan::to_toml_string`] and [`Plan::from_toml_str`] are inverses on any
//! valid plan: the items are written in identifier order and read back into the
//! same ordered map, so `plan == from_toml_str(&to_toml_string(&plan))`. That is
//! the property `export_round_trips` pins down, and it is what makes the export
//! a persistence seam rather than a rendering.
//!
//! A document that a human edited can be *wrong*, and every wrongness that is a
//! matter of shape is refused while it is read: an unknown key, a bad sha, a
//! state outside the four, a plan name that is a path. What is left - an
//! incoherent item, a cycle, a broken budget - is [`crate::replen_plan::validate()`]'s, and the
//! caller that loaded the plan runs it before scheduling anything.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::replen_core::{PlanId, SCHEMA, Version, WORKSPACE_MARKER};

use crate::replen_plan::error::FormatError;
use crate::replen_plan::item::{PlanName, WorkItem};
use crate::replen_plan::plan::Plan;

/// Where a plan exports to, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the export directory.
#[must_use]
pub fn export_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("plans")
}

/// The document as it is stored.
///
/// A separate type from [`Plan`] on purpose: the file's shape is a contract
/// with a human and with git, and the store's shape is a contract with the
/// scheduler. Keeping them apart means the store can gain a field without
/// changing the file's shape, and the file can gain a comment-friendly layout
/// without teaching the store about TOML.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanDocument {
    /// The schema version the document was written against.
    version: Version,
    /// The plan's identity.
    id: PlanId,
    /// The name it exports to.
    name: PlanName,
    /// The declared budget ceiling.
    budget_ceiling: i64,
    /// The items, in identifier order.
    #[serde(default)]
    item: Vec<WorkItem>,
}

impl Plan {
    /// The document, serialized.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError::Write`] when the document cannot be serialized.
    pub fn to_toml_string(&self) -> Result<String, FormatError> {
        let document = PlanDocument {
            version: SCHEMA,
            id: self.id(),
            name: self.name().clone(),
            budget_ceiling: self.budget_ceiling(),
            item: self.items().cloned().collect(),
        };
        toml::to_string_pretty(&document).map_err(|error| FormatError::Write {
            message: error.to_string(),
        })
    }

    /// Read a document back into a plan.
    ///
    /// The version is checked first: a document written by a newer schema is
    /// refused rather than half-read, because half-reading a plan is how an
    /// item silently loses a field it needed.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError::Parse`] when the text is not the document's TOML
    /// shape, [`FormatError::Version`] when it declares a schema this build
    /// cannot read, and [`FormatError::DuplicateItem`] when two blocks name one
    /// identifier.
    pub fn from_toml_str(text: &str) -> Result<Self, FormatError> {
        let document: PlanDocument = toml::from_str(text).map_err(|error| FormatError::Parse {
            message: error.to_string(),
        })?;
        document
            .version
            .check(SCHEMA)
            .map_err(|mismatch| FormatError::Version {
                message: mismatch.to_string(),
            })?;

        let mut items = std::collections::BTreeMap::new();
        for item in document.item {
            if items.insert(item.id, item.clone()).is_some() {
                return Err(FormatError::DuplicateItem { item: item.id });
            }
        }
        Ok(Self::from_parts(
            document.id,
            document.name,
            document.budget_ceiling,
            items,
        ))
    }

    /// Where this plan exports to, given a workspace root.
    #[must_use]
    pub fn export_path(&self, root: &Path) -> PathBuf {
        root.join(export_dir())
            .join(format!("{}.toml", self.name()))
    }

    /// Write the export, creating the plans directory when it is missing.
    ///
    /// Written to a temporary name and renamed, so a crash or a full disk leaves
    /// the previous document intact rather than a truncated one. The export is
    /// in git, and a half-written file that git shows as a diff is a review
    /// conversation nobody wants to have.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError::Write`] when the document cannot be serialized,
    /// and [`FormatError::Io`] when the directory, the temporary file or the
    /// rename cannot be written.
    pub fn write_export(&self, root: &Path) -> Result<PathBuf, FormatError> {
        let path = self.export_path(root);
        let text = self.to_toml_string()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| FormatError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text.as_bytes()).map_err(|error| FormatError::Io {
            path: temporary.display().to_string(),
            message: error.to_string(),
        })?;
        fs::rename(&temporary, &path).map_err(|error| FormatError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Ok(path)
    }
}
