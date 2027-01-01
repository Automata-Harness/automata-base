//! The two declarations resolution needs from outside: who depends on whom, and
//! what a file imports.
//!
//! # Why the dependency table arrives as data
//!
//! ADR-0007 makes one rule the centre of this crate: cross-project resolution
//! follows a declared dependency and nothing else. The declaration itself lives
//! in the project registry under the marker and is compiled by `replen-workspace`
//! (`Project::depends_on() -> &[ProjectId]`). This crate's dependency set is
//! fixed by the crate census and does not include `replen-workspace`, so the
//! declaration arrives as a [`Declared`] the caller builds:
//!
//! ```text
//! for project in registry.projects() {
//!     declared.declare(project.id(), project.depends_on());
//! }
//! ```
//!
//! That seam is also the reason a caller cannot resolve across projects by
//! accident: a [`Declared`] that was never populated resolves nothing across
//! projects, and this crate has no way to populate one from a name.
//!
//! # HEAD only
//!
//! There is no revision here, and no field one could be put in. A declared
//! dependency resolves against the project as it is present in the workspace,
//! at whatever commit that checkout is on, because this harness has no registry,
//! no package version and no artefact to check a pin against. A resolution that
//! depended on a released version is therefore not available at all: it is not
//! approximate, it does not exist (ADR-0007, decision 4).

use std::collections::BTreeMap;

use crate::replen_graph::ProjectKey;

/// Which projects declare a dependency on which.
///
/// Forward only, by construction: [`Declared::allows`] answers "may a reference
/// in `from` resolve into `to`" one direction at a time, and the reverse
/// question - "what depends on `to`" - is staleness, not resolution, so it is
/// not asked here. Both directions are still *declarable*; what the table will
/// not do is treat one declaration as symmetric.
#[derive(Clone, Debug, Default)]
pub struct Declared {
    dependencies: BTreeMap<ProjectKey, Vec<ProjectKey>>,
}

impl Declared {
    /// An empty declaration: nothing resolves across projects.
    ///
    /// The honest default, and the one a caller that has not read the registry
    /// gets. It is also what makes the "no declaration, no edge" test possible
    /// without a fixture.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `project` depends on `depends_on`.
    ///
    /// Sorted and deduplicated, so two declarations of the same dependency are
    /// one, and so a walk over the dependencies is a walk in id order. A project
    /// that lists itself is dropped: it is not a dependency, it is the project -
    /// resolution inside one project is the nearer scopes' work.
    pub fn declare(
        &mut self,
        project: &ProjectKey,
        depends_on: impl IntoIterator<Item = ProjectKey>,
    ) {
        let mut dependencies: Vec<ProjectKey> = depends_on
            .into_iter()
            .filter(|dependency| dependency != project)
            .collect();
        dependencies.sort();
        dependencies.dedup();
        self.dependencies.insert(project.clone(), dependencies);
    }

    /// What `project` declares a dependency on, sorted.
    #[must_use]
    pub fn of(&self, project: &ProjectKey) -> &[ProjectKey] {
        self.dependencies.get(project).map_or(&[], Vec::as_slice)
    }

    /// Whether a reference in `from` may resolve into `to`.
    ///
    /// This is the question a *caller* asks - a query that holds an edge and
    /// wants to know whether the manifest licensed the crossing it claims, or a
    /// validator checking a row before a write. The resolver itself does not
    /// call it: `Resolver::across_dependencies` walks [`Declared::of`], because
    /// it needs the list of dependencies to search rather than a yes/no about
    /// one pair, and asking `allows` while iterating `of` would be the same
    /// membership test written twice.
    ///
    /// Directional: `A` declaring `B` says nothing about `B` resolving into `A`.
    #[must_use]
    pub fn allows(&self, from: &ProjectKey, to: &ProjectKey) -> bool {
        from != to && self.of(from).contains(to)
    }

    /// Whether any dependency was declared at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.dependencies.values().all(Vec::is_empty)
    }
}

/// The files each file imports, as the extractor reported them.
///
/// This is the import graph half of "resolved comes from a deterministic rule
/// (import graph plus unique name)". An entry is a project-relative path, which
/// is what `crate::replen_index::Extraction::imports` holds: the extractor does not
/// resolve an import, it reports the text, and following it is this crate's
/// work.
#[derive(Clone, Debug, Default)]
pub struct Imports {
    files: BTreeMap<ProjectKey, BTreeMap<String, Vec<String>>>,
}

impl Imports {
    /// An empty import graph.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `file` in `project` imports `path`.
    ///
    /// Sorted and deduplicated for the same reason [`Declared::declare`] is: an
    /// import reported twice is one import, and the order of the list must not
    /// depend on the order the extractor happened to emit it in. An empty path
    /// is dropped, because it names no file.
    pub fn add(&mut self, project: &ProjectKey, file: &str, path: impl Into<String>) {
        let path = path.into().trim().to_owned();
        if path.is_empty() || file.trim().is_empty() {
            return;
        }
        let entry = self
            .files
            .entry(project.clone())
            .or_default()
            .entry(file.to_owned())
            .or_default();
        entry.push(path);
        entry.sort();
        entry.dedup();
    }

    /// What `file` in `project` imports, sorted.
    #[must_use]
    pub fn of(&self, project: &ProjectKey, file: &str) -> &[String] {
        self.files
            .get(project)
            .and_then(|files| files.get(file))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether `file` imports the file at `target`.
    ///
    /// Two spellings confirm, and nothing else does: the target's own path, and
    /// the target's path without its extension. The second is there because an
    /// extensionless import is how Rust modules and Python modules are written;
    /// anything looser - a suffix match, a stem match - would confirm a file the
    /// extractor never named, which is a guess wearing a resolution's clothes.
    /// A false negative here costs an edge its `resolved` rung, which is the
    /// trade ADR-0007 makes everywhere: fewer edges, none of them false.
    #[must_use]
    pub fn confirms(&self, project: &ProjectKey, file: &str, target: &str) -> bool {
        let wanted = normalized(target);
        if wanted.is_empty() {
            return false;
        }
        let stem = without_extension(&wanted);
        self.of(project, file).iter().any(|imported| {
            let imported = normalized(imported);
            imported == wanted || imported == stem
        })
    }

    /// How many files the graph holds imports for.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.values().map(BTreeMap::len).sum()
    }

    /// Whether no file has an import recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.values().all(BTreeMap::is_empty)
    }
}

/// A path with `./` removed and `\` turned into `/`.
///
/// Normalisation, not resolution: it makes two spellings of the same relative
/// path comparable without inventing a path neither of them wrote.
fn normalized(path: &str) -> String {
    let mut path = path.trim().replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    path
}

/// A path without its last extension, if it has one.
fn without_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains('/') => stem,
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declaration_is_directional() -> Result<(), Box<dyn std::error::Error>> {
        let core = ProjectKey::parse("core")?;
        let app = ProjectKey::parse("app")?;
        let mut declared = Declared::new();
        declared.declare(&core, [app.clone()]);
        assert!(declared.allows(&core, &app));
        assert!(
            !declared.allows(&app, &core),
            "a declaration is not symmetric"
        );
        assert!(
            !declared.allows(&core, &core),
            "a project is not its own dependency"
        );
        Ok(())
    }

    #[test]
    fn a_declaration_is_sorted_and_deduplicated() -> Result<(), Box<dyn std::error::Error>> {
        let core = ProjectKey::parse("core")?;
        let app = ProjectKey::parse("app")?;
        let web = ProjectKey::parse("web")?;
        let mut declared = Declared::new();
        declared.declare(&core, [web.clone(), app.clone(), web.clone(), core.clone()]);
        assert_eq!(declared.of(&core), [app, web]);
        assert!(declared.allows(&core, &ProjectKey::parse("web")?));
        Ok(())
    }

    #[test]
    fn an_import_confirms_its_path_and_its_stem() -> Result<(), Box<dyn std::error::Error>> {
        let core = ProjectKey::parse("core")?;
        let mut imports = Imports::new();
        imports.add(&core, "src/a.rs", "src/b");
        imports.add(&core, "src/a.rs", "./src/c.rs");
        assert!(imports.confirms(&core, "src/a.rs", "src/b.rs"));
        assert!(imports.confirms(&core, "src/a.rs", "src/c.rs"));
        assert!(!imports.confirms(&core, "src/a.rs", "src/d.rs"));
        // A suffix is not a path: `c.rs` is not what `src/c.rs` wrote.
        assert!(!imports.confirms(&core, "src/a.rs", "c.rs"));
        Ok(())
    }

    #[test]
    fn an_import_list_is_the_same_whatever_order_it_was_added_in()
    -> Result<(), Box<dyn std::error::Error>> {
        let core = ProjectKey::parse("core")?;
        let mut forwards = Imports::new();
        forwards.add(&core, "src/a.rs", "src/b.rs");
        forwards.add(&core, "src/a.rs", "src/c.rs");
        let mut backwards = Imports::new();
        backwards.add(&core, "src/a.rs", "src/c.rs");
        backwards.add(&core, "src/a.rs", "src/b.rs");
        assert_eq!(
            forwards.of(&core, "src/a.rs"),
            backwards.of(&core, "src/a.rs")
        );
        Ok(())
    }

    #[test]
    fn an_extension_is_only_dropped_from_a_file_name() {
        assert_eq!(without_extension("src/b.rs"), "src/b");
        assert_eq!(without_extension("src/b"), "src/b");
        assert_eq!(without_extension("a.b/c"), "a.b/c");
    }
}
