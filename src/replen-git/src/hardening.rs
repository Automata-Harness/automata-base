//! Making a reviewer checkout read-only, and undoable.
//!
//! A detached worktree is not a read-only one: a branch is a movable pointer,
//! and a detached `HEAD` can be committed to like any other checkout. The item
//! this module belongs to says a reviewer worktree "cannot be written", so the
//! claim is made at the layer every reviewer tool goes through: the filesystem.
//!
//! Both the checkout and its administrative directory are made read-only. The
//! tree alone is not enough: git writes `HEAD`, the index and its lock files
//! under `.git/worktrees/<name>/`, so a writable administrative directory would
//! leave `git commit` able to move the checkout while `write(2)` on a source
//! file was refused. Removing write permission from both halves makes a write
//! and a commit fail for the same reason, and the test attempts both.
//!
//! It is a guardrail, not a boundary. A process running as the file owner can
//! `chmod` the tree back; the permission broker and landlock are the boundary,
//! and `SPEC.md` section 13 says so. What this buys is that the ordinary path -
//! the reviewer role's tools, which have no write capability - cannot leave the
//! checkout changed by accident, and that a checkout which *was* changed is a
//! fact `verify` reports instead of a silent difference between two commits.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::replen_git::error::LaneError;

/// Remove write permission from a tree and its administrative directory.
pub fn make_read_only(root: &Path) -> Result<(), LaneError> {
    apply(root, ModeChange::ReadOnly)
}

/// Put back the owner's write permission so the checkout can be removed.
pub fn make_writable(root: &Path) -> Result<(), LaneError> {
    apply(root, ModeChange::Writable)
}

/// Walk one tree, changing the mode only of the entries the walk owns.
///
/// A symlink is skipped: `set_permissions` follows it, so changing a link's
/// mode would change the mode of whatever it points at, which may be outside
/// the checkout. Git stores a symlink as a small blob and the reviewer has no
/// reason to follow one.
#[derive(Clone, Copy)]
enum ModeChange {
    ReadOnly,
    Writable,
}

impl ModeChange {
    const fn is_writable(self) -> bool {
        matches!(self, Self::Writable)
    }
}

fn apply(root: &Path, change: ModeChange) -> Result<(), LaneError> {
    let writable = change.is_writable();
    let metadata = fs::symlink_metadata(root).map_err(|source| LaneError::Io {
        what: "read the mode of a reviewer path",
        path: root.to_path_buf(),
        source,
    })?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Ok(());
    }
    if file_type.is_dir() {
        // Restore the directory first so its children can be reached when the
        // walk removes write permission instead of adding it. The reverse order
        // would leave a read-only directory whose children can no longer be
        // removed after a failure halfway through.
        if writable {
            set_mode(root, &metadata, change)?;
        }
        let entries = fs::read_dir(root).map_err(|source| LaneError::Io {
            what: "list a reviewer directory",
            path: root.to_path_buf(),
            source,
        })?;
        for entry in entries {
            let entry = entry.map_err(|source| LaneError::Io {
                what: "read a reviewer directory entry",
                path: root.to_path_buf(),
                source,
            })?;
            apply(&entry.path(), change)?;
        }
        if !writable {
            set_mode(root, &metadata, change)?;
        }
        return Ok(());
    }
    set_mode(root, &metadata, change)
}

/// Change one entry's mode.
fn set_mode(path: &Path, metadata: &fs::Metadata, change: ModeChange) -> Result<(), LaneError> {
    let mode = metadata.permissions().mode();
    let mode = if change.is_writable() {
        mode | 0o200
    } else {
        mode & !0o222
    };
    fs::set_permissions(path, Permissions::from_mode(mode)).map_err(|source| LaneError::Io {
        what: "change the mode of a reviewer path",
        path: path.to_path_buf(),
        source,
    })
}
