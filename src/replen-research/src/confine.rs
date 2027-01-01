//! The one rule both writers into `<marker>/research` share.
//!
//! Two things this crate writes land under a workspace's `<marker>/research`: the
//! deliberate store ([`crate::replen_research::store`]) and the HTTP body artifacts
//! ([`crate::replen_research::http`], through `replen-net`'s client). Both are paths a caller's
//! workspace can be made to point elsewhere, and both are written on a
//! model-visible action, so both answer the same question before they touch the
//! filesystem: **does this path resolve inside the workspace it claims to belong
//! to?**
//!
//! A path leaves in two ways. The leaf itself can be a link, which each writer
//! refuses on its own because what a link at the leaf means differs - a store
//! file, a body name. And a **mid-path component** can be a link: `<marker>/research`
//! is one normal path component whether it is a directory or a link to `/etc`,
//! and everything below it then lands wherever it points. That second escape is
//! what this module answers, for both writers, so the rule is written once.
//!
//! # The rule is `replen-permissions`', and this module only says the sentence
//!
//! Resolution and the hard-link refusal are not this crate's to decide.
//! `crate::replen_permissions::resource::PathResource::normalize` resolves a path
//! component by component, reads each link's target and splices it into what is
//! left - including a **dangling** link, whose target is followed even when it
//! does not exist yet, because that is exactly the case a lexical reading gets
//! wrong - and refuses a result that is outside the root.
//! `PathResource::require_single_name` refuses the second name a hard link
//! gives one inode, and keeps the Unix-only link count behind a `cfg` helper of
//! its own.
//!
//! This crate resolved paths itself first, in a `resolve_nearest` that walked up
//! to the nearest existing ancestor and rejoined the missing names. It diverged
//! from the tree's rule in a way the reviewer measured: a **dangling** link in a
//! mid-path component was allowed by it and refused by `resolve_path`, so the
//! same tree got two answers, and only the writer failing afterwards kept the
//! bytes inside. A fourth copy of a rule is a fourth chance to disagree with it,
//! so there is no copy now: both writers call the permission crate's rule, and
//! what this module adds is the typed refusal - which path, what it resolved to,
//! and why that is outside.

use std::path::{Path, PathBuf};

use crate::replen_permissions::PermissionError;
use crate::replen_permissions::resource::{PathResource, canonical_root};

use crate::replen_research::error::ResearchError;

/// Resolves a path and refuses one that is outside the workspace it belongs to.
///
/// The root is canonicalised once, by [`canonical_root`], because
/// [`PathResource::normalize`] compares the resolved path against the root it
/// was given: a workspace reached through a link would otherwise strip nothing
/// and refuse a path that is inside it. The path is then resolved by that
/// function, which follows every link in it - a leaf that points out, a
/// mid-path component that points out, and a **dangling** link to a target that
/// does not exist yet - and the answer is refused when it lands outside the
/// root, or is the root itself (a path that resolves to the workspace is the
/// `.` it resolves to, not a file in it).
///
/// # Errors
///
/// [`ResearchError::Internal`] naming the escape and the path, or the
/// filesystem's reason when either the workspace or the path cannot be
/// resolved, or the permission crate's reason when the path is not UTF-8 (which
/// this rule cannot decide, so it refuses rather than guessing).
pub fn confine(root: &Path, path: &Path, what: &str) -> Result<PathResource, ResearchError> {
    let workspace = canonical_root(root).map_err(|error| ResearchError::Internal {
        detail: format!(
            "cannot resolve the workspace at {}: {error}",
            root.display()
        ),
    })?;
    let spec = path.to_str().ok_or_else(|| ResearchError::Internal {
        detail: format!(
            "{what} at {} is not valid UTF-8, so it cannot be confined to {}",
            path.display(),
            workspace.display()
        ),
    })?;
    let resource =
        PathResource::normalize(spec, &workspace).map_err(|error| ResearchError::Internal {
            detail: refusal(&workspace, path, spec, what, &error),
        })?;
    if resource.absolute() == workspace {
        return Err(ResearchError::Internal {
            detail: format!(
                "{what} at {} resolves to the workspace {} itself, and a workspace is not a file \
                 in itself; {what} must resolve inside the workspace",
                path.display(),
                workspace.display()
            ),
        });
    }
    Ok(resource)
}

/// Refuses a file that a second directory entry reaches.
///
/// A **hard link** is the other half of the same rule and needs a different
/// call: `symlink_metadata` cannot tell it from the file, because it *is* the
/// file's inode under a second name, and a read through it answers another
/// tree's bytes under this workspace's name just as a symbolic link does.
/// `replen_permissions`' rule is the one that sees the second name, and its answer
/// is a refusal rather than a rule, because the policy was never asked about the
/// other name. The message is this crate's; the count is the permission crate's.
///
/// # Errors
///
/// [`ResearchError::Internal`] naming the file, the number of names and the
/// remedy when it is a regular file another name reaches, or the permission
/// crate's reason when the path cannot be measured.
pub fn refuse_second_name(resource: &PathResource, what: &str) -> Result<(), ResearchError> {
    match resource.require_single_name() {
        Ok(()) => Ok(()),
        Err(PermissionError::Hardlinked { path, links }) => Err(ResearchError::Internal {
            detail: format!(
                "{what} at {} has {links} names, and it is one file under one name: a hard link \
                 answers another tree's bytes under this workspace's name; delete the other name \
                 and try again",
                path.display()
            ),
        }),
        Err(error) => Err(ResearchError::Internal {
            detail: format!(
                "cannot check {what} at {} for a second name: {error}",
                resource.absolute().display()
            ),
        }),
    }
}

/// The sentence a refused path is refused with.
///
/// The resolved target is named when it can be, because "outside the workspace"
/// alone does not say where the bytes would have landed. The rule has already
/// refused by the time this runs, so the second resolution is only for the
/// message; a path it cannot resolve either is reported as written.
fn refusal(
    workspace: &Path,
    path: &Path,
    spec: &str,
    what: &str,
    error: &PermissionError,
) -> String {
    if matches!(error, PermissionError::EscapesRoot { .. }) {
        let resolved: PathBuf = if Path::new(spec).is_absolute() {
            PathResource::normalize(spec, Path::new("/")).map_or_else(
                |_| path.to_path_buf(),
                |resource| resource.absolute().to_path_buf(),
            )
        } else {
            path.to_path_buf()
        };
        return format!(
            "{what} at {} resolves to {}, which is outside the workspace {}; {what} must resolve \
             inside the workspace, not through a link out of it",
            path.display(),
            resolved.display(),
            workspace.display()
        );
    }
    format!(
        "cannot resolve {what} at {} against the workspace {}: {error}",
        path.display(),
        workspace.display()
    )
}
