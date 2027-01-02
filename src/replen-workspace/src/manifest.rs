//! Reading `.replen/projects.toml` and its project fragments.
//!
//! The document is parsed to a table, then checked against the two keys this
//! file is allowed to have: `version` and `project`. Anything else is a
//! refusal.
//!
//! That strictness is only possible because the registry owns the file. It used
//! to share `.replen/workspace.toml` with `replen-config`'s settings, and a shared file
//! forced this reader to tolerate tables belonging to the other owner - which
//! would have let a mistyped key in a project vanish. The split gives one file
//! one owner, so an unknown key here is an error at the top level as well as
//! inside a project, and there is nowhere for a typo to hide.
//!
//! A fragment under `.replen/projects/*.toml` is one project table and nothing
//! else: no `version` (the registry has one, and a fragment that disagreed
//! would be a second answer to the same question) and no nesting.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::{Table, Value};

use crate::replen_core::{SCHEMA, Version, WORKSPACE_MARKER};

use crate::replen_workspace::error::WorkspaceError;

/// The project registry, relative to the workspace root.
///
/// It is a file of its own rather than a table in `.replen/workspace.toml`, and the
/// reason is ownership: a settings file is read once and written rarely, a
/// registry grows with every project, and a shared file means two readers with
/// two notions of its content. `.replen/workspace.toml` is `replen-config`'s, and this
/// file is this crate's.
#[must_use]
pub fn manifest_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("projects.toml")
}

/// The keys this file may have at its top level.
const KEYS: [&str; 2] = ["version", "project"];

/// The fragment directory, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the fragment directory.
#[must_use]
pub fn fragments_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("projects")
}

/// One project as the manifest declares it.
///
/// A plain shape with no validation: every rule that can refuse a project is
/// applied once, in [`Project::compile`](crate::replen_workspace::Project), so this type cannot
/// disagree with the compiled one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The identity, as a slug.
    pub(crate) id: String,
    /// The display name.
    pub(crate) name: String,
    /// The root, relative to the workspace or absolute.
    pub(crate) root: String,
    /// The languages, by name.
    pub(crate) languages: Vec<String>,
    /// Ignore globs, relative to the root.
    #[serde(default)]
    pub(crate) ignore: Vec<String>,
    /// Build system hints.
    #[serde(default)]
    pub(crate) build: Vec<String>,
    /// The default branch, when the project is a git checkout.
    #[serde(default)]
    pub(crate) default_branch: Option<String>,
    /// The project whose root contains this one.
    #[serde(default)]
    pub(crate) parent: Option<String>,
    /// The projects this one depends on, written `depends_on = ["other"]`.
    ///
    /// The values are untyped on purpose. The accepted form is a project id,
    /// and the form this harness cannot honour - a table carrying a pinned
    /// `rev` - has to be refused with a sentence explaining why, which a
    /// `Vec<String>` cannot produce: `serde` would answer "invalid type: map,
    /// expected a string" and leave the operator guessing. `Project::compile`
    /// is where that sentence is written.
    #[serde(default)]
    pub(crate) depends_on: Vec<Value>,
}

/// A declaration and the file it came from.
pub struct Declared {
    /// The file.
    pub(crate) origin: PathBuf,
    /// What it declared.
    pub(crate) entry: Entry,
}

/// Read the manifest and every fragment, in a deterministic order.
///
/// The inline projects come first, in the order the file writes them, then the
/// fragments in file-name order. Nothing downstream depends on that order - the
/// registry sorts by id - but the *refusals* do, and a refusal that moved
/// between runs would be a flaky test.
pub fn load(root: &Path) -> Result<Vec<Declared>, WorkspaceError> {
    let path = root.join(manifest_path());
    let text = fs::read_to_string(&path).map_err(|source| {
        // A workspace with a `.replen/` but no manifest is one that was never
        // initialised, and the operator needs the same answer as for a
        // manifest that declares nothing.
        if source.kind() == ErrorKind::NotFound {
            return WorkspaceError::NoProjects { path: path.clone() };
        }
        WorkspaceError::Read {
            path: path.clone(),
            source,
        }
    })?;
    let table = text
        .parse::<Table>()
        .map_err(|error| WorkspaceError::Syntax {
            path: path.clone(),
            message: error.to_string(),
        })?;

    check_version(&path, table.get("version"))?;
    refuse_unknown_keys(&path, &table)?;

    let mut declared = Vec::new();
    if let Some(value) = table.get("project") {
        let entries =
            value
                .clone()
                .try_into::<Vec<Entry>>()
                .map_err(|error| WorkspaceError::Invalid {
                    path: path.clone(),
                    message: error.message().to_owned(),
                })?;
        for entry in entries {
            declared.push(Declared {
                origin: path.clone(),
                entry,
            });
        }
    }
    declared.extend(fragments(root)?);
    Ok(declared)
}

/// Refuse a top-level key this file does not define.
///
/// `[[project]]` entries are `deny_unknown_fields` through `serde`; this is the
/// same rule one level up, which `serde` cannot express for a table that is
/// read by key rather than deserialized whole. A settings table written here by
/// mistake is refused with a message naming where it belongs, so the split
/// cannot become a place where a setting is silently ignored.
fn refuse_unknown_keys(path: &Path, table: &Table) -> Result<(), WorkspaceError> {
    for key in table.keys() {
        if KEYS.contains(&key.as_str()) {
            continue;
        }
        return Err(WorkspaceError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "unknown key `{key}`; this file declares projects and nothing else, and \
                 settings belong in {WORKSPACE_MARKER}/workspace.toml"
            ),
        });
    }
    Ok(())
}

/// Check that the document names a schema version this build can read.///
/// The version is required rather than defaulted. A layer that does not say
/// which schema it was written against cannot be checked, and checking is the
/// only thing that makes a future field addition safe.
fn check_version(path: &Path, value: Option<&Value>) -> Result<(), WorkspaceError> {
    let Some(value) = value else {
        return Err(WorkspaceError::Invalid {
            path: path.to_path_buf(),
            message: "`version` is required: add `version = \"1.0\"` before the first \
                      [[project]]"
                .to_owned(),
        });
    };
    let version = value
        .clone()
        .try_into::<Version>()
        .map_err(|error| WorkspaceError::Invalid {
            path: path.to_path_buf(),
            message: error.message().to_owned(),
        })?;
    version
        .check(SCHEMA)
        .map_err(|mismatch| WorkspaceError::Version {
            path: path.to_path_buf(),
            mismatch,
        })
}

/// Read every `*.toml` fragment in file-name order.
fn fragments(root: &Path) -> Result<Vec<Declared>, WorkspaceError> {
    let directory = root.join(fragments_path());
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(WorkspaceError::Read {
                path: directory,
                source,
            });
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| WorkspaceError::Read {
            path: directory.clone(),
            source,
        })?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
            && path.is_file()
        {
            paths.push(path);
        }
    }
    paths.sort();

    let mut declared = Vec::with_capacity(paths.len());
    for path in paths {
        let text = fs::read_to_string(&path).map_err(|source| WorkspaceError::Read {
            path: path.clone(),
            source,
        })?;
        let table = text
            .parse::<Table>()
            .map_err(|error| WorkspaceError::Syntax {
                path: path.clone(),
                message: error.to_string(),
            })?;
        let entry =
            Value::Table(table)
                .try_into::<Entry>()
                .map_err(|error| WorkspaceError::Invalid {
                    path: path.clone(),
                    message: error.message().to_owned(),
                })?;
        declared.push(Declared {
            origin: path,
            entry,
        });
    }
    Ok(declared)
}
