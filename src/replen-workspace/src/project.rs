//! The project identity and the compiled project.
//!
//! A [`ProjectId`] is a declared slug. It is deliberately not derived from the
//! path, from the directory name, or from a hash of either: the graph, the
//! vault and the coverage matrix are keyed by it, so a project that moves keeps
//! its graph, and a directory that is renamed keeps its identity. The cost is
//! that an id has to be written down, and the benefit is that nothing silently
//! re-keys a workspace.
//!
//! A [`Project`] is the compiled form: the id, the canonical root, the
//! languages in canonical form, and the policy the manifest declared. The
//! declaration itself ([`Entry`](crate::replen_workspace::manifest::Entry)) is a plain shape with
//! no validation; everything that can be refused is refused once, here, so a
//! `Registry` cannot hold a half-validated project.

use core::fmt;
use core::str::FromStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use toml::Value;

use crate::replen_workspace::error::WorkspaceError;
use crate::replen_workspace::language::Language;
use crate::replen_workspace::manifest::Entry;

/// The longest id accepted, in characters.
pub const MAX_LEN: usize = 64;

/// A project's identity: a declared slug.
///
/// The shape is `[a-z][a-z0-9_-]*`, at most `MAX_LEN` characters, ending in a
/// letter or a digit. It is also a safe path component, because the derived
/// index and the vault name a project's directory after its id.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId(String);

impl ProjectId {
    /// Validate a slug.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectIdError`] naming the first thing about the text that
    /// cannot be an id: it is empty, too long, not ASCII, does not start with a
    /// lowercase letter, ends with a separator, or carries a character outside
    /// `[a-z0-9_-]`.
    pub fn new(slug: impl Into<String>) -> Result<Self, ProjectIdError> {
        let raw = slug.into();
        if raw.is_empty() {
            return Err(ProjectIdError::Empty);
        }
        if raw.len() > MAX_LEN {
            return Err(ProjectIdError::TooLong { found: raw.len() });
        }
        if !raw.is_ascii() {
            return Err(ProjectIdError::NotAscii);
        }
        let bytes = raw.as_bytes();
        let first = bytes.first().copied().unwrap_or(b'0');
        if !first.is_ascii_lowercase() {
            return Err(ProjectIdError::Leading {
                found: char::from(first),
            });
        }
        let last = bytes.last().copied().unwrap_or(b'0');
        if !last.is_ascii_alphanumeric() {
            return Err(ProjectIdError::Trailing {
                found: char::from(last),
            });
        }
        for (index, byte) in bytes.iter().enumerate() {
            let allowed =
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(*byte, b'-' | b'_');
            if !allowed {
                return Err(ProjectIdError::Character {
                    character: char::from(*byte),
                    index,
                });
            }
        }
        Ok(Self(raw))
    }

    /// The slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for ProjectId {
    type Err = ProjectIdError;

    fn from_str(text: &str) -> Result<Self, ProjectIdError> {
        Self::new(text)
    }
}

/// Why a text cannot be a project id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectIdError {
    /// The text is empty.
    Empty,
    /// The text is longer than `MAX_LEN`.
    TooLong {
        /// The length found.
        found: usize,
    },
    /// The text carries a character outside ASCII.
    NotAscii,
    /// The first character is not a lowercase letter.
    Leading {
        /// The first character found.
        found: char,
    },
    /// The last character is a separator rather than a letter or a digit.
    Trailing {
        /// The last character found.
        found: char,
    },
    /// A character is outside the allowed set.
    Character {
        /// The offending character.
        character: char,
        /// Its index in the text.
        index: usize,
    },
}

impl fmt::Display for ProjectIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("an id is not empty"),
            Self::TooLong { found } => write!(
                f,
                "an id is at most {MAX_LEN} characters, this one is {found}"
            ),
            Self::NotAscii => f.write_str("an id is ASCII"),
            Self::Leading { found } => {
                write!(f, "an id starts with a lowercase letter, not `{found}`")
            }
            Self::Trailing { found } => {
                write!(f, "an id ends with a letter or a digit, not `{found}`")
            }
            Self::Character { character, index } => write!(
                f,
                "`{character}` at index {index} is not allowed in an id: lowercase letters, \
                 digits, `-` and `_` only"
            ),
        }
    }
}

impl std::error::Error for ProjectIdError {}

/// One project, compiled and validated.
///
/// The root is canonical: absolute, with symlinks resolved. Every path
/// comparison in the registry is therefore a real comparison, and a symlink
/// that lands one project inside another is caught at load rather than
/// discovered as a double-attributed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    id: ProjectId,
    name: String,
    root: PathBuf,
    languages: Vec<Language>,
    ignore: Vec<String>,
    build: Vec<String>,
    default_branch: Option<String>,
    parent: Option<ProjectId>,
    depends_on: Vec<ProjectId>,
    origin: PathBuf,
}

impl Project {
    /// Compile one declaration against the workspace root.
    pub(crate) fn compile(
        workspace: &Path,
        origin: &Path,
        entry: Entry,
    ) -> Result<Self, WorkspaceError> {
        let id = ProjectId::new(entry.id.as_str()).map_err(|reason| WorkspaceError::InvalidId {
            origin: origin.to_path_buf(),
            id: entry.id.clone(),
            reason,
        })?;
        let invalid = |field: &'static str, reason: &str| WorkspaceError::InvalidField {
            origin: origin.to_path_buf(),
            project: id.to_string(),
            field,
            reason: reason.to_owned(),
        };

        let name = entry.name.trim();
        if name.is_empty() {
            return Err(invalid(
                "name",
                "a project needs a name to be read in a log",
            ));
        }
        let name = name.to_owned();

        let languages = validated_languages(origin, &id, &entry.languages)?;
        let ignore = patterns(origin, &id, "ignore", entry.ignore)?;
        let build = patterns(origin, &id, "build", entry.build)?;
        let default_branch = validated_branch(origin, &id, entry.default_branch)?;

        let parent = match entry.parent {
            Some(raw) => Some(
                ProjectId::new(raw.as_str())
                    .map_err(|reason| invalid("parent", &reason.to_string()))?,
            ),
            None => None,
        };

        let depends_on = dependencies(origin, &id, entry.depends_on)?;
        let root = resolved_root(workspace, origin, &id, &entry.root)?;

        Ok(Self {
            id,
            name,
            root,
            languages,
            ignore,
            build,
            default_branch,
            parent,
            depends_on,
            origin: origin.to_path_buf(),
        })
    }

    /// The identity.
    #[must_use]
    pub const fn id(&self) -> &ProjectId {
        &self.id
    }

    /// The display name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The root, absolute and with symlinks resolved.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The languages, canonical, sorted and without duplicates.
    #[must_use]
    pub fn languages(&self) -> &[Language] {
        &self.languages
    }

    /// The ignore globs, relative to the root.
    #[must_use]
    pub fn ignore(&self) -> &[String] {
        &self.ignore
    }

    /// The build system hints.
    #[must_use]
    pub fn build(&self) -> &[String] {
        &self.build
    }

    /// The default branch, when the project is a git checkout.
    #[must_use]
    pub fn default_branch(&self) -> Option<&str> {
        self.default_branch.as_deref()
    }

    /// The declared parent, when another project's root contains this one.
    #[must_use]
    pub const fn parent(&self) -> Option<&ProjectId> {
        self.parent.as_ref()
    }

    /// The projects this one declares a dependency on, sorted by id.
    ///
    /// This is the only thing that lets resolution cross from one project to
    /// another: a name match across two projects with no declared dependency is
    /// never resolved (ADR-0007). `parent` is not a dependency - it says whose
    /// root contains this one, which is a fact about the paths, while
    /// `depends_on` says which project this one uses, which is a fact about the
    /// code. A nested project need not depend on its parent, and a dependency
    /// need not be nested.
    ///
    /// # What a dependency can mean, and what it cannot
    ///
    /// There is no version here, because there is nothing to version. This
    /// harness indexes checkouts, not published packages: it has no registry,
    /// no package identity and no artefact. A declared dependency therefore
    /// resolves against the project as it is present in the workspace, at HEAD,
    /// and a resolution that depended on a released version is not available at
    /// all - it is not approximate, it does not exist. A manifest that asks for
    /// one, by pinning a revision, is refused rather than accepted and ignored.
    ///
    /// This is **not** Sourcegraph's package-version resolution. Sourcegraph
    /// resolves a symbol to the repository holding a given package *version*
    /// because it reads published package identities. A `depends_on` entry
    /// claims only that two checkouts are related, and a resolver that turned
    /// that into a version claim would be inventing evidence.
    #[must_use]
    pub fn depends_on(&self) -> &[ProjectId] {
        &self.depends_on
    }

    /// The file that declared this project.
    #[must_use]
    pub fn origin(&self) -> &Path {
        &self.origin
    }
}

/// Validate the declared languages and put them in canonical form.
///
/// Declaring `rust` twice is the same fact twice, and the second copy would
/// make `by_language` answer with a project it already listed, so the sorted
/// list is deduplicated.
fn validated_languages(
    origin: &Path,
    id: &ProjectId,
    declared: &[String],
) -> Result<Vec<Language>, WorkspaceError> {
    if declared.is_empty() {
        return Err(WorkspaceError::InvalidField {
            origin: origin.to_path_buf(),
            project: id.to_string(),
            field: "languages",
            reason: "declare at least one, even for a data project: a project with no language \
                     cannot be indexed"
                .to_owned(),
        });
    }
    let mut languages = Vec::with_capacity(declared.len());
    for raw in declared {
        let language =
            Language::new(raw.as_str()).map_err(|reason| WorkspaceError::InvalidLanguage {
                origin: origin.to_path_buf(),
                project: id.to_string(),
                language: raw.clone(),
                reason,
            })?;
        languages.push(language);
    }
    languages.sort();
    languages.dedup();
    Ok(languages)
}

/// The declared default branch, trimmed; an empty one is refused.
fn validated_branch(
    origin: &Path,
    id: &ProjectId,
    declared: Option<String>,
) -> Result<Option<String>, WorkspaceError> {
    let Some(branch) = declared else {
        return Ok(None);
    };
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(WorkspaceError::InvalidField {
            origin: origin.to_path_buf(),
            project: id.to_string(),
            field: "default_branch",
            reason: "an empty branch name is not a branch".to_owned(),
        });
    }
    Ok(Some(branch.to_owned()))
}

/// Resolve the declared root: canonical, inside the workspace, a directory.
fn resolved_root(
    workspace: &Path,
    origin: &Path,
    id: &ProjectId,
    declared: &str,
) -> Result<PathBuf, WorkspaceError> {
    let text = declared.trim();
    if text.is_empty() {
        return Err(WorkspaceError::InvalidField {
            origin: origin.to_path_buf(),
            project: id.to_string(),
            field: "root",
            reason: "a project needs a root directory".to_owned(),
        });
    }
    let declared = Path::new(text);
    let joined = if declared.is_absolute() {
        declared.to_path_buf()
    } else {
        workspace.join(declared)
    };
    let root = match fs::canonicalize(&joined) {
        Ok(root) => root,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(WorkspaceError::RootMissing {
                id: id.to_string(),
                root: joined,
            });
        }
        Err(source) => {
            return Err(WorkspaceError::Read {
                path: joined,
                source,
            });
        }
    };
    if !root.is_dir() {
        return Err(WorkspaceError::RootNotDirectory {
            id: id.to_string(),
            root,
        });
    }
    if !root.starts_with(workspace) {
        return Err(WorkspaceError::RootOutsideWorkspace {
            id: id.to_string(),
            root,
            workspace: workspace.to_path_buf(),
        });
    }
    Ok(root)
}

/// Validate the declared dependencies: each one is a project id, and nothing
/// else.
///
/// The accepted form is `depends_on = ["other"]`. A table is refused here
/// rather than by `serde`, because the refusal has to say *why* the other form
/// a reader expects - `{ project = "other", rev = "<sha>" }` - cannot be
/// honoured: this harness resolves a declared dependency against the checkout
/// that is present, at HEAD, so a pinned revision is not a stricter claim it
/// could keep, it is a claim it cannot check. Refusing it is the honest answer;
/// accepting it and resolving at HEAD anyway would report a pin nobody
/// verified.
///
/// A duplicate is declared once, for the same reason a language is: `["core",
/// "core"]` is one dependency written twice, and the second copy would make
/// every walk of the graph visit the same edge twice.
fn dependencies(
    origin: &Path,
    id: &ProjectId,
    declared: Vec<Value>,
) -> Result<Vec<ProjectId>, WorkspaceError> {
    let mut dependencies = Vec::with_capacity(declared.len());
    for value in declared {
        let Value::String(raw) = value else {
            return Err(WorkspaceError::InvalidField {
                origin: origin.to_path_buf(),
                project: id.to_string(),
                field: "depends_on",
                reason: format!(
                    "`{value}` is not a project id: write `depends_on = [\"other\"]`. A pinned \
                     revision cannot be honoured, because a dependency resolves against the \
                     project present at HEAD and there is no package version here to check it \
                     against"
                ),
            });
        };
        let raw = raw.trim();
        let dependency = ProjectId::new(raw).map_err(|reason| WorkspaceError::InvalidField {
            origin: origin.to_path_buf(),
            project: id.to_string(),
            field: "depends_on",
            reason: format!("`{raw}` is not a project id: {reason}"),
        })?;
        dependencies.push(dependency);
    }
    dependencies.sort();
    dependencies.dedup();
    Ok(dependencies)
}

/// Validate a list of short strings: non-empty, ASCII, no whitespace inside.
///
/// The glob matcher and the build-system detector belong to later items; what
/// is refused here is a value that cannot be one at all, so an empty string or
/// a stray tab in the manifest is a refusal rather than a pattern that silently
/// matches nothing.
fn patterns(
    origin: &Path,
    id: &ProjectId,
    field: &'static str,
    values: Vec<String>,
) -> Result<Vec<String>, WorkspaceError> {
    let mut kept = Vec::with_capacity(values.len());
    for raw in values {
        let value = raw.trim();
        if value.is_empty() {
            return Err(WorkspaceError::InvalidField {
                origin: origin.to_path_buf(),
                project: id.to_string(),
                field,
                reason: "an empty entry matches nothing; remove it".to_owned(),
            });
        }
        if !value.is_ascii() {
            return Err(WorkspaceError::InvalidField {
                origin: origin.to_path_buf(),
                project: id.to_string(),
                field,
                reason: format!("`{value}` is not ASCII"),
            });
        }
        if value.chars().any(char::is_whitespace) {
            return Err(WorkspaceError::InvalidField {
                origin: origin.to_path_buf(),
                project: id.to_string(),
                field,
                reason: format!("`{value}` carries whitespace, which no path does"),
            });
        }
        kept.push(value.to_owned());
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slugs_a_workspace_uses_are_accepted() -> Result<(), ProjectIdError> {
        for slug in ["replen", "core", "a", "my-project", "project_2"] {
            assert_eq!(ProjectId::new(slug)?.as_str(), slug);
        }
        Ok(())
    }

    #[test]
    fn an_id_that_is_not_a_slug_is_refused() {
        assert_eq!(ProjectId::new(""), Err(ProjectIdError::Empty));
        assert_eq!(
            ProjectId::new("Core"),
            Err(ProjectIdError::Leading { found: 'C' })
        );
        assert_eq!(
            ProjectId::new("core/one"),
            Err(ProjectIdError::Character {
                character: '/',
                index: 4
            })
        );
        assert_eq!(
            ProjectId::new("core one"),
            Err(ProjectIdError::Character {
                character: ' ',
                index: 4
            })
        );
        assert_eq!(
            ProjectId::new("core."),
            Err(ProjectIdError::Trailing { found: '.' })
        );
    }

    #[test]
    fn an_id_is_not_folded_and_a_language_is() -> Result<(), Box<dyn std::error::Error>> {
        // The asymmetry is the design: an identity keeps its spelling, a
        // vocabulary word does not.
        assert!(ProjectId::new("Core").is_err());
        assert_eq!(Language::new("Core")?.as_str(), "core");
        Ok(())
    }
}
