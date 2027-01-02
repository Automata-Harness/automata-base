//! The typed refusals the manifest and the registry produce.
//!
//! Every variant is terminal and maps to `schema.invalid` in the closed set of
//! `docs/errors.md`: the same file read twice cannot start working, so the
//! operator has to change it. The runtime action that code prescribes is
//! "return the violation path, not the schema", which is why every variant
//! carries the path it came from and a [`Display`](fmt::Display) that names
//! one thing to fix.
//!
//! Nothing here is a warning. A workspace whose manifest is ambiguous is a
//! workspace whose graph is wrong in a way nobody notices, and the only cheap
//! moment to refuse is the moment it is read.

use core::fmt;
use std::path::{Path, PathBuf};

use crate::replen_core::VersionMismatch;

use crate::replen_workspace::language::LanguageError;
use crate::replen_workspace::project::ProjectIdError;

/// The code a manifest refusal carries, from `docs/errors.md`.
pub const CODE: &str = "schema.invalid";

/// Why a workspace manifest, a fragment, or a project root was refused.
#[derive(Debug)]
pub enum WorkspaceError {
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
        /// What is wrong, in one clause.
        message: String,
    },
    /// The document names a schema version this build cannot read.
    Version {
        /// The file.
        path: PathBuf,
        /// The refusal, which names both versions.
        mismatch: VersionMismatch,
    },
    /// The manifest declares no project.
    NoProjects {
        /// The manifest.
        path: PathBuf,
    },
    /// A declared id is not a slug.
    InvalidId {
        /// The file that declared it.
        origin: PathBuf,
        /// The id as written.
        id: String,
        /// Why it is not a slug.
        reason: ProjectIdError,
    },
    /// A project declares a language name that cannot be a language name.
    InvalidLanguage {
        /// The file that declared it.
        origin: PathBuf,
        /// The project that declared it.
        project: String,
        /// The language as written.
        language: String,
        /// Why it is not a language name.
        reason: LanguageError,
    },
    /// A project field is present but unusable.
    InvalidField {
        /// The file that declared it.
        origin: PathBuf,
        /// The project that declared it.
        project: String,
        /// The field's name, as the manifest spells it.
        field: &'static str,
        /// What is wrong, in one clause.
        reason: String,
    },
    /// One id is declared twice.
    DuplicateId {
        /// The id.
        id: String,
        /// The file that declared it first.
        first: PathBuf,
        /// The file that declared it again.
        second: PathBuf,
    },
    /// Two projects claim one root.
    DuplicateRoot {
        /// The root, canonicalised.
        root: PathBuf,
        /// The first project, by id.
        first: String,
        /// The second project, by id.
        second: String,
    },
    /// A project's root does not exist.
    RootMissing {
        /// The project.
        id: String,
        /// The root as the manifest resolved it.
        root: PathBuf,
    },
    /// A project's root is not a directory.
    RootNotDirectory {
        /// The project.
        id: String,
        /// The root, canonicalised.
        root: PathBuf,
    },
    /// A project's root is outside the workspace.
    RootOutsideWorkspace {
        /// The project.
        id: String,
        /// The root, canonicalised.
        root: PathBuf,
        /// The workspace root, canonicalised.
        workspace: PathBuf,
    },
    /// A project names a parent that this workspace does not declare.
    UnknownParent {
        /// The project.
        id: String,
        /// The parent it named.
        parent: String,
    },
    /// A project names itself as its parent.
    SelfParent {
        /// The project.
        id: String,
    },
    /// A project's declared parent does not contain its root.
    ParentDoesNotContain {
        /// The project.
        id: String,
        /// The parent it named.
        parent: String,
        /// The project's root, canonicalised.
        root: PathBuf,
        /// The parent's root, canonicalised.
        parent_root: PathBuf,
    },
    /// A project's root sits inside another project's root without declaring it.
    UndeclaredNesting {
        /// The inner project.
        id: String,
        /// The enclosing project.
        enclosing: String,
        /// The inner root, canonicalised.
        root: PathBuf,
        /// The enclosing root, canonicalised.
        enclosing_root: PathBuf,
    },
    /// A project's declared parent is not the nearest enclosing project.
    ParentIsNotNearest {
        /// The project.
        id: String,
        /// The parent it declared.
        declared: String,
        /// The nearest enclosing project.
        nearest: String,
    },
    /// A project depends on an id this workspace does not declare.
    UnknownDependency {
        /// The file that declared the dependency.
        origin: PathBuf,
        /// The project that declared it.
        id: String,
        /// The id it named.
        dependency: String,
    },
    /// A project declares itself as a dependency.
    SelfDependency {
        /// The file that declared it.
        origin: PathBuf,
        /// The project.
        id: String,
    },
    /// Declared dependencies form a cycle.
    DependencyCycle {
        /// The file that declared the edge closing the cycle.
        origin: PathBuf,
        /// Every project in the cycle, in dependency order, with the first
        /// repeated at the end so the sequence closes visibly.
        cycle: Vec<String>,
    },
}

impl WorkspaceError {
    /// The stable, machine-readable code.
    ///
    /// The model branches on this and never on [`Display`](fmt::Display).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        CODE
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        "terminal"
    }

    /// The file the refusal came from, when it came from one.
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            Self::Read { path, .. }
            | Self::Syntax { path, .. }
            | Self::Invalid { path, .. }
            | Self::Version { path, .. }
            | Self::NoProjects { path } => Some(path),
            Self::InvalidId { origin, .. }
            | Self::InvalidLanguage { origin, .. }
            | Self::InvalidField { origin, .. }
            | Self::UnknownDependency { origin, .. }
            | Self::SelfDependency { origin, .. }
            | Self::DependencyCycle { origin, .. } => Some(origin),
            Self::DuplicateId { second, .. } => Some(second),
            Self::DuplicateRoot { .. }
            | Self::RootMissing { .. }
            | Self::RootNotDirectory { .. }
            | Self::RootOutsideWorkspace { .. }
            | Self::UnknownParent { .. }
            | Self::SelfParent { .. }
            | Self::ParentDoesNotContain { .. }
            | Self::UndeclaredNesting { .. }
            | Self::ParentIsNotNearest { .. } => None,
        }
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            Self::Syntax { path, message } | Self::Invalid { path, message } => {
                write!(f, "{}: {message}", path.display())
            }
            Self::Version { path, mismatch } => write!(f, "{}: {mismatch}", path.display()),
            Self::NoProjects { path } => write_no_projects(f, path),
            Self::InvalidId { origin, id, reason } => write_invalid_id(f, origin, id, reason),
            Self::InvalidLanguage {
                origin,
                project,
                language,
                reason,
            } => write_invalid_language(f, origin, project, language, reason),
            Self::InvalidField {
                origin,
                project,
                field,
                reason,
            } => write_invalid_field(f, origin, project, field, reason),
            Self::DuplicateId { id, first, second } => write_duplicate_id(f, id, first, second),
            Self::DuplicateRoot {
                root,
                first,
                second,
            } => write_duplicate_root(f, root, first, second),
            Self::RootMissing { id, root } => {
                write!(f, "project `{id}`: root {} does not exist", root.display())
            }
            Self::RootNotDirectory { id, root } => write!(
                f,
                "project `{id}`: root {} is not a directory",
                root.display()
            ),
            Self::RootOutsideWorkspace {
                id,
                root,
                workspace,
            } => write_root_outside_workspace(f, id, root, workspace),
            Self::UnknownParent { id, parent } => write!(
                f,
                "project `{id}` declares parent `{parent}`, which is not a project in this \
                 workspace"
            ),
            Self::SelfParent { id } => {
                write!(f, "project `{id}` declares itself as its parent")
            }
            Self::ParentDoesNotContain {
                id,
                parent,
                root,
                parent_root,
            } => write_parent_does_not_contain(f, id, parent, root, parent_root),
            Self::UndeclaredNesting {
                id,
                enclosing,
                root,
                enclosing_root,
            } => write_undeclared_nesting(f, id, enclosing, root, enclosing_root),
            Self::ParentIsNotNearest {
                id,
                declared,
                nearest,
            } => write_parent_is_not_nearest(f, id, declared, nearest),
            Self::UnknownDependency {
                origin,
                id,
                dependency,
            } => write_unknown_dependency(f, origin, id, dependency),
            Self::SelfDependency { origin, id } => write!(
                f,
                "{}: project `{id}` depends on itself, which is not a dependency but a cycle of \
                 one",
                origin.display()
            ),
            Self::DependencyCycle { origin, cycle } => write_dependency_cycle(f, origin, cycle),
        }
    }
}

/// The message for [`WorkspaceError::NoProjects`], which names the way out.
fn write_no_projects(f: &mut fmt::Formatter<'_>, path: &Path) -> fmt::Result {
    write!(
        f,
        "{} declares no projects: add a [[project]] table, or run `replen init` to create \
         a workspace",
        path.display()
    )
}

/// The message for [`WorkspaceError::InvalidId`], which names the id and the rule.
fn write_invalid_id(
    f: &mut fmt::Formatter<'_>,
    origin: &Path,
    id: &str,
    reason: &ProjectIdError,
) -> fmt::Result {
    write!(
        f,
        "{}: project id `{id}` is not a slug: {reason}",
        origin.display()
    )
}

/// The message for [`WorkspaceError::InvalidLanguage`], which quotes the name.
fn write_invalid_language(
    f: &mut fmt::Formatter<'_>,
    origin: &Path,
    project: &str,
    language: &str,
    reason: &LanguageError,
) -> fmt::Result {
    write!(
        f,
        "{}: project `{project}` declares the language `{language}`, which is not a \
         language name: {reason}",
        origin.display()
    )
}

/// The message for [`WorkspaceError::InvalidField`], which names the field.
fn write_invalid_field(
    f: &mut fmt::Formatter<'_>,
    origin: &Path,
    project: &str,
    field: &str,
    reason: &str,
) -> fmt::Result {
    write!(
        f,
        "{}: project `{project}` has an invalid `{field}`: {reason}",
        origin.display()
    )
}

/// The message for [`WorkspaceError::DuplicateId`], which names both files.
fn write_duplicate_id(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    first: &Path,
    second: &Path,
) -> fmt::Result {
    write!(
        f,
        "project id `{id}` is declared twice, in {} and in {}: an id is the project's \
         identity, so it cannot be shared",
        first.display(),
        second.display()
    )
}

/// The message for [`WorkspaceError::DuplicateRoot`], which names both projects.
fn write_duplicate_root(
    f: &mut fmt::Formatter<'_>,
    root: &Path,
    first: &str,
    second: &str,
) -> fmt::Result {
    write!(
        f,
        "projects `{first}` and `{second}` both claim {}: one directory cannot be two \
         projects",
        root.display()
    )
}

/// The message for [`WorkspaceError::RootOutsideWorkspace`], which names both roots.
fn write_root_outside_workspace(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    root: &Path,
    workspace: &Path,
) -> fmt::Result {
    write!(
        f,
        "project `{id}`: root {} is outside the workspace at {}; a project belongs to \
         the workspace that owns its index",
        root.display(),
        workspace.display()
    )
}

/// The message for [`WorkspaceError::ParentDoesNotContain`], which names both roots.
fn write_parent_does_not_contain(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    parent: &str,
    root: &Path,
    parent_root: &Path,
) -> fmt::Result {
    write!(
        f,
        "project `{id}` declares parent `{parent}`, but {} does not contain {}",
        parent_root.display(),
        root.display()
    )
}

/// The message for [`WorkspaceError::UndeclaredNesting`], which names the missing key.
fn write_undeclared_nesting(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    enclosing: &str,
    root: &Path,
    enclosing_root: &Path,
) -> fmt::Result {
    write!(
        f,
        "project `{id}` (root {}) sits inside project `{enclosing}` (root {}) but does \
         not declare `parent = \"{enclosing}\"`: an undeclared nested root would have \
         its files claimed twice",
        root.display(),
        enclosing_root.display()
    )
}

/// The message for [`WorkspaceError::ParentIsNotNearest`], which names the rule.
fn write_parent_is_not_nearest(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    declared: &str,
    nearest: &str,
) -> fmt::Result {
    write!(
        f,
        "project `{id}` declares parent `{declared}`, but the nearest enclosing project \
         is `{nearest}`: a parent is the project whose root immediately contains this \
         one"
    )
}

/// The message for [`WorkspaceError::UnknownDependency`], which names the typo's cost.
fn write_unknown_dependency(
    f: &mut fmt::Formatter<'_>,
    origin: &Path,
    id: &str,
    dependency: &str,
) -> fmt::Result {
    write!(
        f,
        "{}: project `{id}` depends on `{dependency}`, which is not a project in this \
         workspace: an undeclared dependency is refused rather than dropped, because a \
         typo would otherwise remove a real one in silence",
        origin.display()
    )
}

/// The message for [`WorkspaceError::DependencyCycle`], which names every project.
fn write_dependency_cycle(
    f: &mut fmt::Formatter<'_>,
    origin: &Path,
    cycle: &[String],
) -> fmt::Result {
    write!(
        f,
        "{}: dependency cycle {}: resolution walks dependencies, and a cycle has no \
         project to start from",
        origin.display(),
        cycle.join(" -> ")
    )
}

impl std::error::Error for WorkspaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Version { mismatch, .. } => Some(mismatch),
            Self::InvalidId { reason, .. } => Some(reason),
            Self::InvalidLanguage { reason, .. } => Some(reason),
            _ => None,
        }
    }
}
