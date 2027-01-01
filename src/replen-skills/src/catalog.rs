//! Discovery: the three layers, the conflict rule, and the catalog.
//!
//! A skill is a directory with a `SKILL.toml` in it, and discovery looks in
//! three places, highest precedence first:
//!
//! | Layer | Directory | Set by |
//! |---|---|---|
//! | project | `<project>/<marker>/skills` | [`Layers::with_project`] |
//! | workspace | `<workspace>/<marker>/skills` | [`Layers::with_workspace`] |
//! | global | `~/.config/replen/skills` | [`Layers::with_global`] |
//!
//! # Why the global layer is injectable
//!
//! [`Layers::new`] sets no layer at all and reads no environment variable, so a
//! test that builds a catalog is a test that reads exactly the directories it
//! named - never the machine it happens to run on. [`Layers::for_workspace`]
//! and [`Layers::for_project`] are the two constructors that consult the
//! environment, and they do it through [`global_skills_dir_in`], which takes
//! `XDG_CONFIG_HOME` and `HOME` as arguments so the rule itself is testable
//! without mutating a process-wide variable that a parallel test runner shares.
//!
//! # Conflicts
//!
//! Two layers declaring one name is ambiguous, and the ambiguity is not
//! resolved by precedence: a workspace that silently lost its version of a
//! skill to the global one would be a workspace whose instructions changed
//! under it. The higher layer must say `override = true`, and then it wins.
//! Only the higher declaration may say it - `override = true` in a lower layer
//! is not a promotion, and the conflict is still refused, because letting a
//! lower layer beat a higher one is a privilege inversion dressed as a
//! resolution rule.
//!
//! A conflict is a refusal for the whole catalog, because nothing in the two
//! files decides which one is installed. A *malformed* skill is not: it is
//! dropped from the installed set and reported in [`Catalog::rejected`], so
//! `replen doctor` names it while every other skill still loads. The distinction is
//! the difference between "this file is wrong" and "these two files disagree".
//!
//! # Dependencies
//!
//! `skill.dependencies` names other skills that must be installed. The check
//! runs to a fixpoint, so a skill that depends on a malformed skill is refused
//! too: the alternative is an installed skill whose dependency silently is not
//! there.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_skills::error::SkillError;
use crate::replen_skills::manifest;
use crate::replen_skills::schema::{Layer, Skill, SkillName};

/// The skills directory, relative to a project or workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn skills_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("skills")
}

/// The skills directory inside the global configuration directory.
const GLOBAL_DIR: &str = "skills";

/// The global skills directory, from the environment.
///
/// This is the one place a catalog reaches the environment, and it is not for
/// tests: [`Layers::with_global`] replaces it. See [`global_skills_dir_in`] for
/// the rule itself.
#[must_use]
pub fn global_skills_dir() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("REPLEN_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(explicit.join(GLOBAL_DIR));
    }
    let home = std::env::var_os("HOME");
    global_skills_dir_in(None, home.as_deref())
}

/// The global skills directory, given the environment values.
///
/// Canonical root is `~/.replen/skills`; `REPLEN_HOME` overrides when it
/// names an absolute directory. The legacy `$XDG_CONFIG_HOME/replen/skills`
/// and `$HOME/.config/replen/skills` locations are no longer canonical: the
/// `_xdg` parameter is kept for API stability and ignored.
#[must_use]
pub fn global_skills_dir_in(_xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let home = home?;
    Some(PathBuf::from(home).join(WORKSPACE_MARKER).join(GLOBAL_DIR))
}

/// The directories a catalog is built from.
///
/// The setters take the skills directory itself - the one that holds
/// `<name>/SKILL.toml` - so a caller can point a layer at a fixture. The
/// constructors take a project or workspace root and derive it.
#[derive(Debug, Clone, Default)]
pub struct Layers {
    project: Option<PathBuf>,
    workspace: Option<PathBuf>,
    global: Option<PathBuf>,
}

impl Layers {
    /// No layer at all.
    ///
    /// It reads no environment variable, which is what makes a test hermetic:
    /// a catalog built from `Layers::new()` sees nothing but what the test adds.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The workspace layer of a workspace root, plus the global layer.
    ///
    /// This is the constructor the daemon uses: `root` is the directory that
    /// holds the marker directory, and the project layer is added by
    /// [`Layers::with_project`] once a project is selected.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        Self {
            project: None,
            workspace: Some(root.join(skills_dir())),
            global: global_skills_dir(),
        }
    }

    /// The project layer of a project root, plus the global layer.
    #[must_use]
    pub fn for_project(root: &Path) -> Self {
        Self {
            project: Some(root.join(skills_dir())),
            workspace: None,
            global: global_skills_dir(),
        }
    }

    /// Set the project layer, highest precedence.
    #[must_use]
    pub fn with_project(mut self, directory: impl Into<PathBuf>) -> Self {
        self.project = Some(directory.into());
        self
    }

    /// Set the workspace layer.
    #[must_use]
    pub fn with_workspace(mut self, directory: impl Into<PathBuf>) -> Self {
        self.workspace = Some(directory.into());
        self
    }

    /// Set the global layer.
    ///
    /// The point of the setter: a test points this at a fixture, so no test
    /// reads `~/.config`.
    #[must_use]
    pub fn with_global(mut self, directory: impl Into<PathBuf>) -> Self {
        self.global = Some(directory.into());
        self
    }

    /// The layers that are set, highest precedence first.
    #[must_use]
    pub fn roots(&self) -> Vec<(Layer, &Path)> {
        let mut roots = Vec::with_capacity(3);
        if let Some(project) = &self.project {
            roots.push((Layer::Project, project.as_path()));
        }
        if let Some(workspace) = &self.workspace {
            roots.push((Layer::Workspace, workspace.as_path()));
        }
        if let Some(global) = &self.global {
            roots.push((Layer::Global, global.as_path()));
        }
        roots
    }
}

/// Every skill the layers declare, and every declaration that was refused.
#[derive(Debug)]
pub struct Catalog {
    skills: BTreeMap<SkillName, Skill>,
    rejected: Vec<SkillError>,
    consulted: Vec<(Layer, PathBuf)>,
}

impl Catalog {
    /// Discover and validate every skill in every layer.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::Read`] when a layer directory exists and cannot be
    /// read, and [`SkillError::Conflict`] when two layers declare one name and
    /// the higher one does not set `override = true`. A malformed declaration
    /// is not an error here: it is left out of the catalog and reported by
    /// [`Catalog::rejected`], so one bad file does not hide the rest.
    pub fn load(layers: &Layers) -> Result<Self, SkillError> {
        let mut skills: BTreeMap<SkillName, Skill> = BTreeMap::new();
        let mut rejected = Vec::new();
        let mut consulted = Vec::new();
        let mut seen: Vec<PathBuf> = Vec::new();

        for (layer, root) in layers.roots() {
            // A layer that is not there is absent, not an error. Two layers
            // that resolve to one directory are one layer: a workspace root and
            // a project root can be the same directory, and reading it twice
            // would report every skill in it as a conflict with itself.
            let Ok(canonical) = fs::canonicalize(root) else {
                continue;
            };
            if seen.contains(&canonical) {
                continue;
            }
            seen.push(canonical);
            consulted.push((layer, root.to_path_buf()));

            let directories = read_layer(layer, root, &mut rejected)?;
            for directory in directories {
                if !manifest::declares_itself(&directory) {
                    rejected.push(SkillError::MissingManifest {
                        path: directory.join(manifest::MANIFEST),
                        markdown: manifest::markdown_beside(&directory),
                    });
                    continue;
                }
                let path = directory.join(manifest::MANIFEST);
                match manifest::parse(&path, layer) {
                    Ok(skill) => install(&mut skills, skill)?,
                    Err(error) => rejected.push(error),
                }
            }
        }

        resolve_dependencies(&mut skills, &mut rejected);

        Ok(Self {
            skills,
            rejected,
            consulted,
        })
    }

    /// Every installed skill, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&Skill> {
        self.skills.values().collect()
    }

    /// One installed skill, by name.
    #[must_use]
    pub fn show(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }

    /// Every declaration that was refused, in discovery order.
    ///
    /// This is what `replen doctor`'s `skills` check prints: each entry names its
    /// file and, when it came from a declaration, its key.
    #[must_use]
    pub fn rejected(&self) -> &[SkillError] {
        &self.rejected
    }

    /// The layers that were read, highest precedence first.
    ///
    /// A layer whose directory does not exist is not here: the catalog reports
    /// what it read, not what it looked for.
    #[must_use]
    pub fn layers(&self) -> &[(Layer, PathBuf)] {
        &self.consulted
    }

    /// How many skills are installed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Whether no skill is installed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Whether every declaration the layers hold is installed.
    ///
    /// # Errors
    ///
    /// Returns every refusal when at least one declaration was dropped. The
    /// catalog is still usable - the installed skills are exactly the ones that
    /// validated - but the answer to "is this catalog clean" is no.
    pub fn validate(&self) -> Result<(), &[SkillError]> {
        if self.rejected.is_empty() {
            Ok(())
        } else {
            Err(&self.rejected)
        }
    }
}

/// Read one layer's skill directories, in file-name order.
fn read_layer(
    layer: Layer,
    root: &Path,
    rejected: &mut Vec<SkillError>,
) -> Result<Vec<PathBuf>, SkillError> {
    let entries = fs::read_dir(root).map_err(|source| SkillError::Read {
        path: root.to_path_buf(),
        source,
    })?;
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| SkillError::Read {
            path: root.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            directories.push(path);
        } else if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == manifest::MANIFEST)
        {
            // A manifest loose in the skills root declares no name that a
            // directory could hold, and silently ignoring it would leave an
            // author with a skill that is never installed and no message.
            rejected.push(SkillError::Invalid {
                path,
                key: "skill".to_owned(),
                reason: format!(
                    "a skill is a directory of its own, `<skills>/<name>/{}`; a manifest directly \
                     under the {layer} skills root belongs in a directory named after the skill",
                    manifest::MANIFEST
                ),
            });
        }
    }
    directories.sort();
    Ok(directories)
}

/// Add one parsed skill, or refuse the catalog.
///
/// Candidates arrive in precedence order, so the skill already in the map is
/// always the higher one and its `override` is the one that decides.
fn install(skills: &mut BTreeMap<SkillName, Skill>, skill: Skill) -> Result<(), SkillError> {
    match skills.entry(skill.name().clone()) {
        Entry::Vacant(slot) => {
            slot.insert(skill);
            Ok(())
        }
        Entry::Occupied(higher) => {
            let winner = higher.get();
            if winner.overrides() {
                // The higher layer said it shadows the lower one, so the lower
                // declaration is not installed and is not a finding either.
                return Ok(());
            }
            Err(SkillError::Conflict {
                name: skill.name().to_string(),
                higher: winner.layer(),
                higher_path: winner.path().to_path_buf(),
                lower: skill.layer(),
                lower_path: skill.path().to_path_buf(),
            })
        }
    }
}

/// Drop every skill whose dependencies are not installed, to a fixpoint.
///
/// A second pass is required because dropping one skill can orphan the skills
/// that depended on it. The loop ends because every round removes at least one
/// skill, and the catalog is finite.
fn resolve_dependencies(skills: &mut BTreeMap<SkillName, Skill>, rejected: &mut Vec<SkillError>) {
    loop {
        let mut orphaned: Vec<(SkillName, SkillName, PathBuf)> = Vec::new();
        for skill in skills.values() {
            for dependency in skill.dependencies() {
                if !skills.contains_key(dependency) {
                    orphaned.push((
                        skill.name().clone(),
                        dependency.clone(),
                        skill.path().to_path_buf(),
                    ));
                }
            }
        }
        if orphaned.is_empty() {
            return;
        }
        for (name, dependency, path) in orphaned {
            if skills.remove(&name).is_some() {
                rejected.push(SkillError::MissingDependency {
                    path,
                    skill: name.to_string(),
                    dependency: dependency.to_string(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_skills::error::DEPENDENCIES_KEY;
    use crate::replen_skills::schema::{Activation, Transport, Visibility};

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A description every generated manifest can share.
    const DESCRIPTION: &str = "Triage a failing build log and name the first actionable error.";

    /// A fresh directory for one test, removed when the test ends.
    ///
    /// The guard is held by the test's scope, so the fixture goes away even
    /// when an assertion fails, and a removal that fails fails the test rather
    /// than leaving the directory for whoever finds the disk full.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// A manifest that validates, with the description the test chose.
    fn manifest_named(name: &str, description: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{description}\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Read the log and report the first actionable error.\n\
             \"\"\"\n"
        )
    }

    /// A manifest that validates with the shared description.
    fn manifest(name: &str) -> String {
        manifest_named(name, DESCRIPTION)
    }

    /// Write `<root>/<name>/SKILL.toml`.
    fn write_skill(root: &Path, name: &str, body: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(manifest::MANIFEST), body)?;
        Ok(())
    }

    /// Write one more file inside a skill directory.
    fn write_file(root: &Path, name: &str, file: &str, text: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(file), text)?;
        Ok(())
    }

    /// The one refusal a single-skill catalog produced.
    fn only_refusal(catalog: &Catalog) -> Result<&SkillError, Box<dyn std::error::Error>> {
        let rejected = catalog.rejected();
        if rejected.len() != 1 {
            return Err(format!("expected exactly one refusal, got {}", rejected.len()).into());
        }
        rejected
            .first()
            .ok_or_else(|| "the single refusal must be reachable".into())
    }

    #[test]
    fn catalog_reads_every_layer() -> TestResult {
        let dir = temp_dir("layers");
        let project = dir.join("project");
        let workspace = dir.join("workspace");
        let global = dir.join("global");
        write_skill(&project, "alpha", &manifest("alpha"))?;
        write_skill(&workspace, "beta", &manifest("beta"))?;
        write_skill(&global, "gamma", &manifest("gamma"))?;

        let layers = Layers::new()
            .with_project(&project)
            .with_workspace(&workspace)
            .with_global(&global);
        let catalog = Catalog::load(&layers)?;

        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog.show("alpha").map(Skill::layer),
            Some(Layer::Project)
        );
        assert_eq!(
            catalog.show("beta").map(Skill::layer),
            Some(Layer::Workspace)
        );
        assert_eq!(catalog.show("gamma").map(Skill::layer), Some(Layer::Global));
        assert!(catalog.validate().is_ok());
        assert_eq!(catalog.layers().len(), 3);
        Ok(())
    }

    #[test]
    fn catalog_the_global_layer_is_injectable() -> TestResult {
        let dir = temp_dir("injectable");
        let global = dir.join("global");
        write_skill(&global, "alpha", &manifest("alpha"))?;

        // No layer at all: nothing from this machine leaks in.
        let empty = Catalog::load(&Layers::new())?;
        assert!(empty.is_empty());
        assert!(empty.rejected().is_empty());

        // The fixture, named explicitly, is the only global layer read.
        let catalog = Catalog::load(&Layers::new().with_global(&global))?;
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.show("alpha").map(Skill::layer), Some(Layer::Global));

        // The rule the constructor consults, tested without the environment.
        let xdg = OsStr::new("/xdg");
        let home = OsStr::new("/home/someone");
        assert_eq!(
            global_skills_dir_in(Some(xdg), Some(home)),
            Some(PathBuf::from("/home/someone/.replen/skills"))
        );
        assert_eq!(
            global_skills_dir_in(Some(OsStr::new("relative")), Some(home)),
            Some(PathBuf::from("/home/someone/.replen/skills"))
        );
        assert_eq!(global_skills_dir_in(None, None), None);
        Ok(())
    }

    #[test]
    fn catalog_same_name_in_two_layers_conflicts_without_override() -> TestResult {
        let dir = temp_dir("conflict");
        let project = dir.join("project");
        let global = dir.join("global");
        write_skill(
            &project,
            "triage",
            &manifest_named("triage", "The project version of the triage skill."),
        )?;
        write_skill(
            &global,
            "triage",
            &manifest_named("triage", "The global version of the triage skill."),
        )?;

        let layers = Layers::new().with_project(&project).with_global(&global);
        let Err(error) = Catalog::load(&layers) else {
            return Err("two layers declaring one name must be refused".into());
        };

        let rendered = error.to_string();
        assert_eq!(error.code(), "schema.invalid");
        assert!(rendered.contains("triage"), "{rendered}");
        assert!(
            rendered.contains(
                &project
                    .join("triage")
                    .join("SKILL.toml")
                    .display()
                    .to_string()
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                &global
                    .join("triage")
                    .join("SKILL.toml")
                    .display()
                    .to_string()
            ),
            "{rendered}"
        );
        assert!(rendered.contains("override = true"), "{rendered}");
        Ok(())
    }

    #[test]
    fn catalog_override_lets_the_higher_layer_shadow_the_lower() -> TestResult {
        let dir = temp_dir("override");
        let project = dir.join("project");
        let global = dir.join("global");
        let mut higher = manifest_named("triage", "The project version of the triage skill.");
        higher.push_str("override = true\n");
        write_skill(&project, "triage", &higher)?;
        write_skill(
            &global,
            "triage",
            &manifest_named("triage", "The global version of the triage skill."),
        )?;

        let layers = Layers::new().with_project(&project).with_global(&global);
        let catalog = Catalog::load(&layers)?;

        assert_eq!(catalog.len(), 1);
        let skill = catalog
            .show("triage")
            .ok_or("the overriding skill must be installed")?;
        assert_eq!(skill.layer(), Layer::Project);
        assert_eq!(
            skill.description(),
            "The project version of the triage skill."
        );
        assert!(skill.overrides());
        Ok(())
    }

    #[test]
    fn catalog_override_in_the_lower_layer_does_not_shadow() -> TestResult {
        let dir = temp_dir("lower-override");
        let project = dir.join("project");
        let global = dir.join("global");
        write_skill(
            &project,
            "triage",
            &manifest_named("triage", "The project version of the triage skill."),
        )?;
        let mut lower = manifest_named("triage", "The global version of the triage skill.");
        lower.push_str("override = true\n");
        write_skill(&global, "triage", &lower)?;

        // A lower layer cannot promote itself: the conflict still stands.
        let layers = Layers::new().with_project(&project).with_global(&global);
        let Err(error) = Catalog::load(&layers) else {
            return Err("override in the lower layer must not resolve the conflict".into());
        };
        assert!(error.to_string().contains("override = true"), "{error}");
        Ok(())
    }

    #[test]
    fn no_skill_md_read() -> TestResult {
        let dir = temp_dir("no-skill-md");
        let root = dir.join("skills");

        // A directory with both files: the TOML is the skill, and the Markdown
        // beside it declares something else entirely.
        write_skill(
            &root,
            "triage",
            &manifest_named("triage", "The TOML version of the triage skill."),
        )?;
        write_file(
            &root,
            "triage",
            "SKILL.md",
            "---\nname: triage\ndescription: The Markdown version, which is not read.\n---\n\n\
             Do something the TOML never says.\n",
        )?;

        // A directory with only the Markdown: it is not a skill, and the
        // refusal says so instead of leaving an empty catalog.
        std::fs::create_dir_all(root.join("markdown-only"))?;
        write_file(
            &root,
            "markdown-only",
            "SKILL.md",
            "---\nname: markdown-only\ndescription: Only Markdown here.\n---\n",
        )?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let skill = catalog
            .show("triage")
            .ok_or("the TOML is the skill and must be installed")?;
        assert_eq!(skill.description(), "The TOML version of the triage skill.");
        assert!(
            !skill
                .instructions()
                .contains("Do something the TOML never says")
        );
        assert_eq!(
            skill.path(),
            root.join("triage").join(manifest::MANIFEST).as_path()
        );

        assert!(catalog.show("markdown-only").is_none());
        assert_eq!(catalog.len(), 1);
        let refusal = only_refusal(&catalog)?.to_string();
        assert!(refusal.contains("SKILL.toml"), "{refusal}");
        assert!(refusal.contains("SKILL.md"), "{refusal}");
        assert!(refusal.contains("ADR-0004"), "{refusal}");
        Ok(())
    }

    #[test]
    fn catalog_a_malformed_skill_names_its_file_and_key() -> TestResult {
        let dir = temp_dir("malformed");
        let root = dir.join("skills");
        let mut body = manifest("triage");
        body.push_str("categry = \"build\"\n");
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("skill.categry"));
        let path = error.path().ok_or("a declaration refusal names its file")?;
        assert!(path.ends_with("SKILL.toml"), "{}", path.display());
        let rendered = error.to_string();
        assert!(rendered.contains(&path.display().to_string()), "{rendered}");
        assert!(rendered.contains("`skill.categry`"), "{rendered}");
        Ok(())
    }

    #[test]
    fn catalog_a_malformed_skill_is_not_installed() -> TestResult {
        let dir = temp_dir("not-installed");
        let root = dir.join("skills");
        let mut body = manifest("broken");
        body.push_str("extra = 1\n");
        write_skill(&root, "broken", &body)?;
        write_skill(&root, "whole", &manifest("whole"))?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        assert!(catalog.show("broken").is_none());
        assert!(catalog.show("whole").is_some());
        assert_eq!(catalog.len(), 1);
        assert!(catalog.validate().is_err());
        assert_eq!(catalog.rejected().len(), 1);
        Ok(())
    }

    #[test]
    fn catalog_instructions_over_the_bound_are_refused() -> TestResult {
        let dir = temp_dir("instructions");
        let root = dir.join("skills");
        let bound = crate::replen_skills::schema::INSTRUCTION_LINE_BOUND;

        // Escaped newlines rather than a multi-line string, so the number of
        // lines is the number this test asked for.
        let manifest_with = |name: &str, lines: usize| {
            let body = vec!["Report the first actionable error."; lines].join("\\n");
            format!(
                "[skill]\n\
                 name = \"{name}\"\n\
                 version = \"0.1.0\"\n\
                 description = \"{DESCRIPTION}\"\n\
                 category = \"build\"\n\
                 visibility = \"internal\"\n\
                 activation = \"manual\"\n\
                 instructions = \"{body}\"\n"
            )
        };
        write_skill(&root, "small", &manifest_with("small", bound - 1))?;
        write_skill(&root, "huge", &manifest_with("huge", bound))?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let small = catalog
            .show("small")
            .ok_or("a skill under the bound is installed")?;
        assert_eq!(small.instructions_line_count(), bound - 1);

        assert!(catalog.show("huge").is_none());
        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("skill.instructions"));
        assert!(
            error.to_string().contains("progressive disclosure"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn catalog_an_unknown_dependency_is_refused() -> TestResult {
        let dir = temp_dir("dependency");
        let root = dir.join("skills");
        let mut body = manifest("triage");
        body.push_str("dependencies = [\"nowhere\"]\n");
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        assert!(catalog.show("triage").is_none());
        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some(DEPENDENCIES_KEY));
        assert!(error.to_string().contains("nowhere"), "{error}");
        Ok(())
    }

    #[test]
    fn catalog_a_dependency_on_a_malformed_skill_is_refused_too() -> TestResult {
        let dir = temp_dir("dependency-cascade");
        let root = dir.join("skills");
        let mut broken = manifest("base");
        broken.push_str("categry = \"build\"\n");
        write_skill(&root, "base", &broken)?;
        let mut dependent = manifest("dependent");
        dependent.push_str("dependencies = [\"base\"]\n");
        write_skill(&root, "dependent", &dependent)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        // `base` is malformed, so it is not installed, so `dependent` cannot be
        // either: an installed skill whose dependency is missing is worse than
        // two refusals.
        assert!(catalog.is_empty());
        let keys: Vec<Option<&str>> = catalog.rejected().iter().map(SkillError::key).collect();
        assert!(keys.contains(&Some("skill.categry")), "{keys:?}");
        assert!(keys.contains(&Some(DEPENDENCIES_KEY)), "{keys:?}");
        Ok(())
    }

    #[test]
    fn catalog_a_pure_skill_may_not_declare_permissions() -> TestResult {
        let dir = temp_dir("purity");
        let root = dir.join("skills");
        write_file(
            &root,
            "triage",
            "triage.py",
            "def run(args):\n    return args\n",
        )?;
        let mut body = manifest("triage");
        body.push_str("[python]\nmodule = \"triage\"\npure = true\n");
        body.push_str("[permissions]\nnetwork = true\n");
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        assert!(catalog.is_empty());
        assert_eq!(only_refusal(&catalog)?.key(), Some("python.pure"));
        Ok(())
    }

    #[test]
    fn catalog_a_stdio_server_needs_subprocess() -> TestResult {
        let dir = temp_dir("mcp");
        let root = dir.join("skills");
        let server =
            "[[mcp]]\nname = \"obsidian\"\ntransport = \"stdio\"\ncommand = \"obsidian-mcp\"\n";

        // Absent: the skill declares no permissions at all.
        let mut absent = manifest("triage");
        absent.push_str(server);
        write_skill(&root, "triage", &absent)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        assert!(catalog.is_empty());
        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("mcp[0].transport"));
        assert!(error.to_string().contains("subprocess = true"), "{error}");

        // Explicitly false: the table is there and the capability is not. A
        // regression that read "the table is present" as "the capability is
        // declared" would pass the absence case above and fail this one.
        let mut refused = manifest("triage");
        refused.push_str(server);
        refused.push_str("[permissions]\nsubprocess = false\n");
        write_skill(&root, "triage", &refused)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        assert!(catalog.is_empty(), "`subprocess = false` is not a grant");
        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("mcp[0].transport"));
        assert!(error.to_string().contains("subprocess = true"), "{error}");

        // The same server with the permission it needs installs.
        let mut allowed = manifest("triage");
        allowed.push_str(server);
        allowed.push_str("[permissions]\nsubprocess = true\n");
        write_skill(&root, "triage", &allowed)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let skill = catalog
            .show("triage")
            .ok_or("the declared server installs")?;
        assert_eq!(skill.mcp().len(), 1);
        assert_eq!(skill.mcp()[0].transport(), Transport::Stdio);
        assert_eq!(skill.mcp()[0].command(), Some("obsidian-mcp"));
        Ok(())
    }

    #[test]
    fn catalog_an_http_server_needs_network() -> TestResult {
        let dir = temp_dir("mcp-http");
        let root = dir.join("skills");
        let server = "[[mcp]]\nname = \"notes\"\ntransport = \"http\"\nurl = \"https://notes.example/mcp\"\n";

        let mut unpermitted = manifest("triage");
        unpermitted.push_str(server);
        write_skill(&root, "triage", &unpermitted)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        assert_eq!(only_refusal(&catalog)?.key(), Some("mcp[0].transport"));

        let mut permitted = manifest("triage");
        permitted.push_str(server);
        permitted.push_str("[permissions]\nnetwork = true\n");
        write_skill(&root, "triage", &permitted)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let skill = catalog
            .show("triage")
            .ok_or("the permitted server installs")?;
        assert_eq!(skill.mcp()[0].transport(), Transport::Http);
        assert_eq!(skill.mcp()[0].url(), Some("https://notes.example/mcp"));
        assert_eq!(skill.mcp()[0].command(), None);

        // A server that is already running has no command to spawn.
        let mut commanded = manifest("triage");
        commanded.push_str(server);
        commanded.push_str("command = \"notes-mcp\"\n");
        commanded.push_str("[permissions]\nnetwork = true\n");
        write_skill(&root, "triage", &commanded)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        assert_eq!(only_refusal(&catalog)?.key(), Some("mcp[0].command"));
        Ok(())
    }

    #[test]
    fn catalog_an_unpinned_requirement_is_refused() -> TestResult {
        let dir = temp_dir("requirement");
        let root = dir.join("skills");
        write_file(
            &root,
            "triage",
            "triage.py",
            "def run(args):\n    return args\n",
        )?;
        let mut body = manifest("triage");
        body.push_str("[python]\nmodule = \"triage\"\npure = true\nrequirements = [\"tomli\"]\n");
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("python.requirements[0]"));
        assert!(
            error.to_string().contains("distribution==version"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn catalog_an_unknown_permission_is_refused() -> TestResult {
        let dir = temp_dir("permission");
        let root = dir.join("skills");
        let mut body = manifest("triage");
        body.push_str("[permissions]\nfilesystem = [\"execute:.\"]\n");
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("permissions.filesystem[0]"));
        assert!(error.to_string().contains("execute"), "{error}");
        Ok(())
    }

    #[test]
    fn catalog_a_tool_entry_must_resolve() -> TestResult {
        let dir = temp_dir("entry");
        let root = dir.join("skills");
        let mut body = manifest("triage");
        body.push_str(
            "[tools.triage]\nentry = \"nowhere:triage\"\ndescription = \"Group failures.\"\n",
        );
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("tools.triage.entry"));
        assert!(error.to_string().contains("nowhere"), "{error}");
        Ok(())
    }

    #[test]
    fn catalog_a_name_must_match_its_directory() -> TestResult {
        let dir = temp_dir("name");
        let root = dir.join("skills");
        write_skill(&root, "directory", &manifest("declaration"))?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("skill.name"));
        assert!(error.to_string().contains("directory"), "{error}");
        Ok(())
    }

    #[test]
    fn catalog_a_flat_manifest_is_refused() -> TestResult {
        let dir = temp_dir("flat");
        let root = dir.join("skills");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join(manifest::MANIFEST), manifest("triage"))?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("skill"));
        assert!(catalog.is_empty());
        Ok(())
    }

    #[test]
    fn catalog_a_missing_layer_is_absent_not_an_error() -> TestResult {
        let dir = temp_dir("absent");
        let catalog = Catalog::load(
            &Layers::new()
                .with_project(dir.join("nothing-here"))
                .with_global(dir.join("nor-here")),
        )?;
        assert!(catalog.is_empty());
        assert!(catalog.validate().is_ok());
        assert_eq!(catalog.layers().len(), 0);
        Ok(())
    }

    #[test]
    fn catalog_a_skill_carries_its_whole_declaration() -> TestResult {
        let dir = temp_dir("shape");
        let root = dir.join("skills");
        write_file(
            &root,
            "triage",
            "triage.py",
            "def triage(args):\n    return {\"groups\": []}\n",
        )?;
        let body = format!(
            "[skill]\n\
             name = \"triage\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"build\"\n\
             visibility = \"public\"\n\
             activation = \"auto\"\n\
             triggers = [\"build failed\", \"triage log\"]\n\
             instructions = \"\"\"\n\
             Group the failures and report the first actionable one.\n\
             \"\"\"\n\
             [python]\n\
             module = \"triage\"\n\
             pure = false\n\
             [tools.triage]\n\
             entry = \"triage:triage\"\n\
             description = \"Group build failures by target.\"\n\
             [permissions]\n\
             filesystem = [\"read:.\"]\n"
        );
        write_skill(&root, "triage", &body)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let skill = catalog.show("triage").ok_or("the skill must install")?;

        assert_eq!(skill.name().as_str(), "triage");
        assert_eq!(skill.version(), "0.1.0");
        assert_eq!(skill.category(), "build");
        assert_eq!(skill.visibility(), Visibility::Public);
        assert_eq!(skill.activation(), Activation::Auto);
        assert_eq!(skill.triggers().len(), 2);
        assert_eq!(skill.tools().len(), 1);
        assert_eq!(skill.permissions().filesystem().len(), 1);
        assert!(!skill.permissions().network());
        assert!(skill.python().is_some_and(|python| !python.pure()));
        assert_eq!(skill.catalog_line(), format!("triage: {DESCRIPTION}"));
        Ok(())
    }

    #[test]
    fn catalog_the_repository_fixture_validates() -> TestResult {
        // The committed example tree: the shape an author copies, kept honest
        // by the same parser the daemon uses.
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills"))
            .join("..")
            .join("..")
            .join("fixtures/skills/example")
            .join(WORKSPACE_MARKER)
            .join("skills");
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        if let Err(rejected) = catalog.validate() {
            let rendered: Vec<String> = rejected.iter().map(ToString::to_string).collect();
            return Err(format!("the committed fixture must validate: {rendered:?}").into());
        }
        assert_eq!(catalog.len(), 2, "the fixture declares two skills");
        assert!(catalog.show("build-log-triage").is_some());
        assert!(catalog.show("changelog-guard").is_some());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn catalog_a_module_outside_the_directory_is_refused() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("symlink");
        let root = dir.join("skills");
        std::fs::write(dir.join("outside.py"), "def run(args):\n    return args\n")?;
        write_file(&root, "triage", "keep.py", "")?;
        let mut body = manifest("triage");
        body.push_str("[python]\nmodule = \"linked\"\npure = true\n");
        write_skill(&root, "triage", &body)?;
        // A vendored file is not a link to one: the module must live inside the
        // skill directory after symlink resolution.
        symlink(
            dir.join("outside.py"),
            root.join("triage").join("linked.py"),
        )?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        let error = only_refusal(&catalog)?;
        assert_eq!(error.key(), Some("python.module"));
        assert!(error.to_string().contains("vendored"), "{error}");
        Ok(())
    }
}
