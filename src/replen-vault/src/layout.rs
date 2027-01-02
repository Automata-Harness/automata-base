//! Where the vault lives, what a folder means, and the read-only handle on it.
//!
//! # Finding the vault from a workspace
//!
//! A workspace is a directory with a `.replen/` in it (`SPEC.md` section 3). The
//! vault is `<workspace>/.replen/vault`, and there is exactly one per workspace: a
//! note about two projects must not be stored twice, and a workspace-wide vault
//! is what makes a wikilink resolvable without knowing which project wrote it.
//!
//! [`Vault::discover`] takes the workspace root, which is what `replen doctor
//! --root` and `replen init` have. [`Vault::discover_from`] walks up from a
//! directory to the nearest ancestor with a `.replen/`, which is what a command
//! started in a subdirectory needs. The walk stops at the first `.replen/` it finds
//! even when that workspace has no vault: the answer is then "this workspace
//! has no vault", not "keep looking", because a vault belonging to an ancestor
//! workspace is a different workspace's knowledge.
//!
//! # The three folders, and what they mean
//!
//! | Folder | Visibility | What belongs there |
//! |---|---|---|
//! | `public/` | `public` | knowledge that may be exported outside the workspace |
//! | `internal/` | `internal` | knowledge that stays in the workspace |
//! | `_meta/` | `meta` | the vault's own scaffolding: index cards, generated lists |
//!
//! The folder is the rule and the frontmatter is the declaration, and they have
//! to agree. A note in `public/` that declares `visibility: internal` is a note
//! one of the two mechanisms will get wrong: an exporter that trusts the
//! frontmatter publishes something the folder says is private, and one that
//! trusts the folder publishes something the author marked private. So the
//! disagreement is reported rather than resolved ([`crate::replen_vault::VaultReport`]), and
//! the fix is a human moving the file or editing the line.
//!
//! A note at the vault root, or in a folder this crate does not know, is
//! *unfiled*: no rule applies, so nothing is reported. `.replen/vault/README.md`
//! is such a note, and it is deliberately legal - a vault may carry a note that
//! explains the vault.
//!
//! # Reading is read-only
//!
//! A [`Vault`] holds a path and nothing else. Every read goes to the
//! filesystem and returns a value; nothing is cached, so nothing can be stale
//! and nothing can be written back. [`Vault::init`] creates directories, which
//! is the only write a handle performs.

use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_permissions::{PathResource, PermissionError};

use crate::replen_vault::error::{PathDefect, VaultError};
use crate::replen_vault::note::{Note, NotePath};

/// The workspace's marker directory, under the name this crate published it by
/// before the name moved to `replen-core`.
///
/// It is the same item, not a second value: a re-export cannot drift from the
/// constant the way a copied literal could. `replen-cli` and `replen-daemon` still
/// name it this way, and their slices (H8.115b) replace the call site with
/// `crate::replen_core::WORKSPACE_MARKER`; the alias goes with the last caller.
pub use crate::replen_core::WORKSPACE_MARKER as AI_DIR;

/// The vault's directory name, inside [`WORKSPACE_MARKER`].
pub const VAULT_DIR: &str = "vault";

/// The folder that holds knowledge meant to be exportable.
pub const PUBLIC: &str = "public";

/// The folder that holds knowledge meant to stay in the workspace.
pub const INTERNAL: &str = "internal";

/// The folder that holds the vault's own scaffolding.
pub const META: &str = "_meta";

/// Who may read a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Visibility {
    /// Knowledge that may be exported outside the workspace.
    Public,
    /// Knowledge that stays in the workspace.
    Internal,
    /// The vault's own scaffolding.
    Meta,
}

impl Visibility {
    /// The three visibilities, in folder order.
    pub const ALL: [Self; 3] = [Self::Public, Self::Internal, Self::Meta];

    /// The word the frontmatter declares and the report uses.
    ///
    /// Not the folder name: `_meta` is the folder and `meta` is the word, and
    /// the two are different on purpose - the underscore keeps the folder
    /// sorted away from the notes in a file listing, and the frontmatter says
    /// what the note *is*.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Meta => "meta",
        }
    }

    /// The folder that declares this visibility.
    #[must_use]
    pub const fn folder(self) -> &'static str {
        match self {
            Self::Public => PUBLIC,
            Self::Internal => INTERNAL,
            Self::Meta => META,
        }
    }

    /// Read the word, exactly.
    ///
    /// Case is not folded: `Public` is not `public`, because a visibility is a
    /// declaration that an exporter compares against, and a declaration that
    /// silently changes spelling is the same defect as an identity that does.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "public" => Some(Self::Public),
            "internal" => Some(Self::Internal),
            "meta" => Some(Self::Meta),
            _ => None,
        }
    }

    /// The visibility a folder declares, when it declares one.
    #[must_use]
    pub fn of_folder(folder: &str) -> Option<Self> {
        match folder {
            PUBLIC => Some(Self::Public),
            INTERNAL => Some(Self::Internal),
            META => Some(Self::Meta),
            _ => None,
        }
    }
}

impl core::fmt::Display for Visibility {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A read-only handle on a vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vault {
    root: PathBuf,
}

impl Vault {
    /// The vault of the workspace rooted at `workspace_root`.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Missing`], naming `replen init`, when there is no
    /// vault there, and [`VaultError::NotDirectory`] when something that is not
    /// a directory is in its place.
    pub fn discover(workspace_root: &Path) -> Result<Self, VaultError> {
        Self::open(&workspace_root.join(WORKSPACE_MARKER).join(VAULT_DIR))
    }

    /// The vault of the nearest ancestor of `dir` that has a `.replen/`.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Missing`] when no ancestor has a `.replen/`, or when
    /// the nearest one has no vault.
    pub fn discover_from(dir: &Path) -> Result<Self, VaultError> {
        let mut current = Some(dir);
        while let Some(root) = current {
            if root.join(WORKSPACE_MARKER).is_dir() {
                return Self::discover(root);
            }
            current = root.parent();
        }
        Err(VaultError::Missing {
            path: dir.join(WORKSPACE_MARKER).join(VAULT_DIR),
        })
    }

    /// Open the directory at `root` as a vault.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Missing`] when it is not there,
    /// [`VaultError::NotDirectory`] when it is a file, and
    /// [`VaultError::Read`] when it cannot be resolved.
    pub fn open(root: &Path) -> Result<Self, VaultError> {
        match fs::metadata(root) {
            Ok(metadata) if metadata.is_dir() => {
                let canonical = fs::canonicalize(root).map_err(|source| VaultError::Read {
                    path: root.to_path_buf(),
                    source,
                })?;
                Ok(Self { root: canonical })
            }
            Ok(_) => Err(VaultError::NotDirectory {
                path: root.to_path_buf(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(VaultError::Missing {
                    path: root.to_path_buf(),
                })
            }
            Err(source) => Err(VaultError::Read {
                path: root.to_path_buf(),
                source,
            }),
        }
    }

    /// Create the vault layout in the workspace at `workspace_root`.
    ///
    /// This is what `replen init` calls. It creates the three folders and nothing
    /// else: no note, no index, no marker file. Running it twice is not an
    /// error, so a workspace whose vault was partly deleted can be repaired by
    /// running the same command again.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Layout`] when a directory cannot be created.
    pub fn init(workspace_root: &Path) -> Result<Self, VaultError> {
        let root = workspace_root.join(WORKSPACE_MARKER).join(VAULT_DIR);
        for folder in Visibility::ALL {
            let path = root.join(folder.folder());
            fs::create_dir_all(&path).map_err(|source| VaultError::Layout { path, source })?;
        }
        Self::open(&root)
    }

    /// The vault's root, canonical.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a note lives on disk.
    #[must_use]
    pub fn path_of(&self, note: &NotePath) -> PathBuf {
        self.root.join(note.as_str())
    }

    /// Every note's path, in a stable order.
    ///
    /// Dot-directories are skipped, because `.obsidian/` and `.trash/` are the
    /// application's, not the vault's, and a symlink is skipped because
    /// following one can leave the vault or loop.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Layout`] when a directory cannot be listed, and
    /// [`VaultError::NotePath`] when a file name is not a usable note path.
    pub fn note_paths(&self) -> Result<Vec<NotePath>, VaultError> {
        let mut found = Vec::new();
        Self::walk(&self.root, "", &mut found)?;
        found.sort();
        Ok(found)
    }

    /// Walk one directory, appending what it holds.
    fn walk(directory: &Path, prefix: &str, found: &mut Vec<NotePath>) -> Result<(), VaultError> {
        let entries = fs::read_dir(directory).map_err(|source| VaultError::Layout {
            path: directory.to_path_buf(),
            source,
        })?;

        for entry in entries {
            let entry = entry.map_err(|source| VaultError::Layout {
                path: directory.to_path_buf(),
                source,
            })?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let kind = entry.file_type().map_err(|source| VaultError::Layout {
                path: entry.path(),
                source,
            })?;
            if kind.is_symlink() {
                continue;
            }

            let relative = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };

            if kind.is_dir() {
                Self::walk(&entry.path(), &relative, found)?;
            } else if Path::new(name).extension().is_some_and(|ext| ext == "md") {
                let path = NotePath::parse(&relative).map_err(|reason| VaultError::NotePath {
                    path: relative.clone(),
                    reason,
                })?;
                found.push(path);
            }
        }

        Ok(())
    }

    /// Read one note.
    ///
    /// The note has to name one file inside the vault. A hardlink is a second
    /// directory entry for one inode, and the resolved path of the name the
    /// caller used is that name, so a rule cannot see the other one. A symlink
    /// is followed, and a note path that resolves outside the vault is refused
    /// before it is opened. The tool read asks the authority before it opens a
    /// note; every reader that does not go through that surface - the index,
    /// the report, the knowledge fusion - goes through this function, so the
    /// same check lives here, once.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Read`] when the file cannot be read,
    /// [`VaultError::Note`] when its bytes are not a note,
    /// [`VaultError::NotePath`] when its name cannot be a note path, resolves
    /// outside the vault, or names a file with another name; the defect says
    /// which, and the link count is in the hardlink defect.
    pub fn read(&self, note: &NotePath) -> Result<Note, VaultError> {
        // The permission crate's check, not a second copy: it resolves the
        // name against the vault root and reads the link count of the regular
        // file it reaches. A name that resolves outside is refused here, with
        // the path defect the read actions use, so the `fs::read` below never
        // follows a link out of the vault. A name that does not resolve is
        // left to that read, which reports the missing or unreadable file with
        // its own error; this adds the path facts and changes nothing else.
        match PathResource::normalize(note.as_str(), &self.root) {
            Ok(resolved) => {
                if let Err(PermissionError::Hardlinked { links, .. }) =
                    resolved.require_single_name()
                {
                    return Err(VaultError::NotePath {
                        path: note.to_string(),
                        reason: PathDefect::Hardlinked { links },
                    });
                }
            }
            Err(PermissionError::EscapesRoot { .. }) => {
                return Err(VaultError::NotePath {
                    path: note.to_string(),
                    reason: PathDefect::EscapesVault,
                });
            }
            Err(_) => {}
        }
        let path = self.path_of(note);
        let bytes = fs::read(&path).map_err(|source| VaultError::Read {
            path: path.clone(),
            source,
        })?;
        let source = String::from_utf8(bytes).map_err(|error| VaultError::Note {
            path: note.to_string(),
            defect: crate::replen_vault::error::not_utf8(&error),
        })?;
        Note::parse(note.clone(), source).map_err(|defect| VaultError::Note {
            path: note.to_string(),
            defect,
        })
    }

    /// Read every note, in path order.
    ///
    /// # Errors
    ///
    /// As [`Vault::read`], for the first note that cannot be read or parsed.
    pub fn load(&self) -> Result<Vec<Note>, VaultError> {
        let mut notes = Vec::new();
        for path in self.note_paths()? {
            notes.push(self.read(&path)?);
        }
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visibility_is_the_word_it_declares() {
        for visibility in Visibility::ALL {
            assert_eq!(Visibility::parse(visibility.as_str()), Some(visibility));
            assert_eq!(Visibility::of_folder(visibility.folder()), Some(visibility));
        }
        assert_eq!(Visibility::parse("Public"), None);
        assert_eq!(Visibility::parse(""), None);
    }

    #[test]
    fn the_folders_are_the_three_the_layout_names() {
        assert_eq!(Visibility::Public.folder(), "public");
        assert_eq!(Visibility::Internal.folder(), "internal");
        assert_eq!(Visibility::Meta.folder(), "_meta");
    }

    #[test]
    fn the_word_and_the_folder_differ_only_for_meta() {
        // The folder is `_meta` so it sorts away from the notes; the word is
        // `meta`, because that is what a note declares. A note whose
        // frontmatter said `_meta` would be declaring its folder, not itself.
        assert_eq!(Visibility::Meta.folder(), "_meta");
        assert_eq!(Visibility::Meta.as_str(), "meta");
        assert_eq!(Visibility::of_folder("_meta"), Some(Visibility::Meta));
        assert_eq!(Visibility::parse("meta"), Some(Visibility::Meta));
        assert_eq!(Visibility::of_folder("meta"), None);
        assert_eq!(Visibility::parse("_meta"), None);
    }
}
