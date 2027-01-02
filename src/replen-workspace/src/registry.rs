//! The registry: every project of a workspace, and the three lookups.
//!
//! A workspace is loaded once and then asked three questions, which are the
//! three ways anything downstream finds a project:
//!
//! - **by id**, when the graph, the vault or a plan names a project directly;
//! - **by path**, when a file has to be attributed to the project that owns it.
//!   The longest matching root wins, which is the rule that keeps a nested
//!   project's files out of its parent;
//! - **by language**, when a query or an extractor asks which projects it can
//!   run over.
//!
//! Loading is where every invariant is enforced, so a `Registry` that exists is
//! a workspace whose roots are unique, contained and correctly nested, and
//! whose declared dependencies name real projects without a cycle. The
//! lookups cannot fail; they answer `None` or an empty list, because a path
//! outside every project is a normal fact - the workspace's own `.replen/` is not
//! project content.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_workspace::error::WorkspaceError;
use crate::replen_workspace::language::Language;
use crate::replen_workspace::manifest;
use crate::replen_workspace::project::{Project, ProjectId};

/// Every project of one workspace.
#[derive(Debug, Clone)]
pub struct Registry {
    root: PathBuf,
    projects: BTreeMap<ProjectId, Project>,
}

impl Registry {
    /// Load the workspace rooted at `root`.
    ///
    /// `root` is the directory that holds `.replen/`, not the `.replen/` directory
    /// itself. It is canonicalised, and so is every project root, so the paths
    /// this returns are comparable with the paths an indexer walks.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError`] when the workspace cannot be read, when the
    /// manifest does not fit its shape, when it names a schema version this
    /// build cannot read, when it declares no project, or when two projects
    /// cannot be told apart: a duplicated id, a shared root, an undeclared
    /// nesting, a parent that is not the nearest enclosing project, a missing
    /// or non-directory root, or a root outside the workspace. A dependency
    /// graph that cannot be walked is refused too: a dependency on an
    /// undeclared project, a project that depends on itself, or a cycle.
    pub fn load(root: &Path) -> Result<Self, WorkspaceError> {
        let root = fs::canonicalize(root).map_err(|source| WorkspaceError::Read {
            path: root.to_path_buf(),
            source,
        })?;

        let declared = manifest::load(&root)?;
        if declared.is_empty() {
            return Err(WorkspaceError::NoProjects {
                path: root.join(manifest::manifest_path()),
            });
        }

        let mut projects: BTreeMap<ProjectId, Project> = BTreeMap::new();
        for item in declared {
            let project = Project::compile(&root, &item.origin, item.entry)?;
            if let Some(first) = projects.get(project.id()) {
                return Err(WorkspaceError::DuplicateId {
                    id: project.id().to_string(),
                    first: first.origin().to_path_buf(),
                    second: item.origin,
                });
            }
            projects.insert(project.id().clone(), project);
        }

        check_roots(&projects)?;
        check_nesting(&projects)?;
        check_dependencies(&projects)?;

        Ok(Self { root, projects })
    }

    /// The workspace root, canonical.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every project, sorted by id.
    ///
    /// Sorted rather than in file order, so two workspaces that declare the
    /// same projects in different files produce the same sequence and a diff of
    /// two runs is empty.
    pub fn projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.values()
    }

    /// The project with this id.
    #[must_use]
    pub fn get(&self, id: &ProjectId) -> Option<&Project> {
        self.projects.get(id)
    }

    /// The project that owns this path, by longest matching root.
    ///
    /// A relative path is read against the workspace root. A path that exists
    /// is attributed by its real location, so a symlink into a project resolves
    /// to that project; a path that does not exist yet has no real location and
    /// is attributed lexically. A path outside every project is `None`.
    #[must_use]
    pub fn by_path(&self, path: &Path) -> Option<&Project> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let resolved = fs::canonicalize(&absolute).unwrap_or(absolute);
        self.projects
            .values()
            .filter(|project| resolved.starts_with(project.root()))
            .max_by_key(|project| project.root().components().count())
    }

    /// The projects that declare this language, sorted by id.
    #[must_use]
    pub fn by_language(&self, language: &Language) -> Vec<&Project> {
        self.projects
            .values()
            .filter(|project| project.languages().contains(language))
            .collect()
    }
}

/// Refuse two ids on one root.
///
/// The roots are canonical by the time they arrive, so this catches a symlink
/// that lands one project's root on another's as well as a literal repetition:
/// the same directory under two ids would give every file in it two owners.
fn check_roots(projects: &BTreeMap<ProjectId, Project>) -> Result<(), WorkspaceError> {
    let mut seen: BTreeMap<&Path, &ProjectId> = BTreeMap::new();
    for project in projects.values() {
        if let Some(first) = seen.insert(project.root(), project.id()) {
            return Err(WorkspaceError::DuplicateRoot {
                root: project.root().to_path_buf(),
                first: first.to_string(),
                second: project.id().to_string(),
            });
        }
    }
    Ok(())
}

/// Enforce the nesting rules.
///
/// Two passes, because they answer two different questions. The first checks
/// that a declared parent exists and contains the child. The second checks the
/// converse, which is the rule that actually protects attribution: a project
/// whose root sits inside another's must declare it, and must declare the
/// *nearest* one. A chain that skipped a level would describe a tree the paths
/// do not have, and the skip would be invisible at every later query.
fn check_nesting(projects: &BTreeMap<ProjectId, Project>) -> Result<(), WorkspaceError> {
    for project in projects.values() {
        let Some(parent_id) = project.parent() else {
            continue;
        };
        if parent_id == project.id() {
            return Err(WorkspaceError::SelfParent {
                id: project.id().to_string(),
            });
        }
        let Some(parent) = projects.get(parent_id) else {
            return Err(WorkspaceError::UnknownParent {
                id: project.id().to_string(),
                parent: parent_id.to_string(),
            });
        };
        if project.root() == parent.root() || !project.root().starts_with(parent.root()) {
            return Err(WorkspaceError::ParentDoesNotContain {
                id: project.id().to_string(),
                parent: parent_id.to_string(),
                root: project.root().to_path_buf(),
                parent_root: parent.root().to_path_buf(),
            });
        }
    }

    for project in projects.values() {
        let Some(nearest) = enclosing(projects, project) else {
            continue;
        };
        match project.parent() {
            None => {
                return Err(WorkspaceError::UndeclaredNesting {
                    id: project.id().to_string(),
                    enclosing: nearest.id().to_string(),
                    root: project.root().to_path_buf(),
                    enclosing_root: nearest.root().to_path_buf(),
                });
            }
            Some(parent) if parent != nearest.id() => {
                return Err(WorkspaceError::ParentIsNotNearest {
                    id: project.id().to_string(),
                    declared: parent.to_string(),
                    nearest: nearest.id().to_string(),
                });
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The project whose root immediately contains this one's.
///
/// The project itself is excluded: a root contains itself, so without the
/// exclusion every project would report itself as its own nearest enclosing
/// project.
fn enclosing<'a>(
    projects: &'a BTreeMap<ProjectId, Project>,
    project: &Project,
) -> Option<&'a Project> {
    projects
        .values()
        .filter(|candidate| candidate.id() != project.id())
        .filter(|candidate| project.root().starts_with(candidate.root()))
        .max_by_key(|candidate| candidate.root().components().count())
}

/// Refuse a dependency graph that cannot be walked.
///
/// Three shapes are refused, in the order a resolver would meet them:
///
/// - a project that depends on itself, which is a cycle of one and gets its own
///   message rather than being described as a two-project loop;
/// - a dependency on an id no project declares, naming the file, the project
///   and the id. It is refused rather than dropped because a dropped edge is
///   invisible: a typo would remove a real dependency and the graph would still
///   look complete;
/// - a cycle, naming every project in it. Resolution follows dependencies, so
///   `a -> b -> a` is an infinite walk rather than a resolution order.
///
/// The edges are resolved once, before the cycle walk, so the walk itself
/// cannot fall off the graph. Projects are visited in id order and each
/// project's dependencies are already sorted, so the refusal a bad workspace
/// produces is the same refusal every time it is read.
fn check_dependencies(projects: &BTreeMap<ProjectId, Project>) -> Result<(), WorkspaceError> {
    let mut edges: BTreeMap<&ProjectId, Vec<&Project>> = BTreeMap::new();
    for project in projects.values() {
        let mut targets = Vec::with_capacity(project.depends_on().len());
        for dependency in project.depends_on() {
            if dependency == project.id() {
                return Err(WorkspaceError::SelfDependency {
                    origin: project.origin().to_path_buf(),
                    id: project.id().to_string(),
                });
            }
            let target =
                projects
                    .get(dependency)
                    .ok_or_else(|| WorkspaceError::UnknownDependency {
                        origin: project.origin().to_path_buf(),
                        id: project.id().to_string(),
                        dependency: dependency.to_string(),
                    })?;
            targets.push(target);
        }
        edges.insert(project.id(), targets);
    }

    let mut state: BTreeMap<&ProjectId, Visit> = BTreeMap::new();
    let mut open: Vec<&ProjectId> = Vec::new();
    for project in projects.values() {
        walk(project, &edges, &mut state, &mut open)?;
    }
    Ok(())
}

/// How far a project's walk has got.
#[derive(PartialEq, Eq)]
enum Visit {
    /// On the stack: one of its dependencies is being walked.
    Open,
    /// Every dependency below it has been walked.
    Done,
}

/// Walk one project's dependencies depth-first.
///
/// Reaching a dependency that is still [`Visit::Open`] is the cycle: it is on
/// the stack, so the stack from that project to the current one is exactly the
/// loop, and [`cycle_through`] names it.
fn walk<'a>(
    project: &'a Project,
    edges: &'a BTreeMap<&'a ProjectId, Vec<&'a Project>>,
    state: &mut BTreeMap<&'a ProjectId, Visit>,
    open: &mut Vec<&'a ProjectId>,
) -> Result<(), WorkspaceError> {
    let id = project.id();
    if state.get(id) == Some(&Visit::Done) {
        return Ok(());
    }
    state.insert(id, Visit::Open);
    open.push(id);

    if let Some(targets) = edges.get(id) {
        for dependency in targets {
            match state.get(dependency.id()) {
                Some(Visit::Done) => {}
                Some(Visit::Open) => {
                    return Err(WorkspaceError::DependencyCycle {
                        origin: project.origin().to_path_buf(),
                        cycle: cycle_through(open, dependency.id()),
                    });
                }
                None => walk(dependency, edges, state, open)?,
            }
        }
    }

    open.pop();
    state.insert(id, Visit::Done);
    Ok(())
}

/// The cycle that closes at `closing`, named project by project.
///
/// `open` is the walk's stack, so the projects from `closing` to the current
/// one are the loop; `closing` is appended once more so the message reads
/// `a -> b -> a` rather than leaving the reader to close it.
fn cycle_through(open: &[&ProjectId], closing: &ProjectId) -> Vec<String> {
    // The closing project is open, so it is on the stack; the fallback keeps
    // the message naming the whole stack rather than nothing if that ever
    // stopped holding.
    let start = open
        .iter()
        .position(|project| *project == closing)
        .unwrap_or(0);
    let mut cycle: Vec<String> = open[start..].iter().map(ToString::to_string).collect();
    cycle.push(closing.to_string());
    cycle
}
