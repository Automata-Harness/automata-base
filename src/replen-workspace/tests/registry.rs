//! The registry, exercised against workspaces built in a temporary directory.
//!
//! Every workspace here is created from scratch under the fixture root and
//! removed when the test ends, so nothing depends on the host's checkouts, its
//! home directory, or the order the tests run in. The paths are real files,
//! because the registry canonicalises them and a fabricated path would not be
//! canonicalisable.
//!
//! The fixture root is `REPLEN_TEST_TMPDIR` when it is set, and `/tmp/opencode/`
//! otherwise: approved for external access, and outside every checkout. It is
//! not `target/`, which sits inside a git checkout - a fixture there would let
//! a test that asks what happens outside a repository find the parent's `.git`
//! instead - and never the system temporary directory when the harness names
//! one.
//!
//! The four properties these tests exist for, in the order the design depends
//! on them:
//!
//! 1. two projects in one workspace stay separate, so symbol identities cannot
//!    collide across checkouts;
//! 2. a file is attributed to the *deepest* project that contains it, with
//!    three levels of nesting, because the failure that matters is an inner
//!    project's files being credited to its parent;
//! 3. an id is a declared slug, so moving a project's directory changes
//!    nothing downstream;
//! 4. every ambiguity is refused when the workspace is read, because the graph
//!    that a bad manifest produces is wrong silently.

use std::path::{Path, PathBuf};

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_testkit::TempDir;
use replen_base::replen_workspace::{Language, Project, ProjectId, Registry, WorkspaceError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A scratch workspace, removed when the test ends.
///
/// The directory comes from [`replen_base::replen_testkit::TempDir`], so it lives under the
/// shared fixture root - `REPLEN_TEST_TMPDIR` when the harness sets it, the host's
/// temporary directory joined with `opencode` otherwise - and its drop raises
/// when the removal fails. A swallowed removal is the leak the fixture root
/// exists to prevent, and this file used to do exactly that in two places.
struct Scratch {
    root: TempDir,
}

impl Scratch {
    /// Create an empty workspace with a `.replen/` directory.
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root = TempDir::new(name)?;
        std::fs::create_dir_all(root.join(WORKSPACE_MARKER))?;
        Ok(Self { root })
    }

    /// The workspace root.
    fn root(&self) -> &Path {
        self.root.path()
    }

    /// Create a directory inside the workspace, parents included.
    fn dir(&self, relative: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = self.root.join(relative);
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Write a file inside the workspace, creating its directory.
    fn file(&self, relative: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, "// fixture\n")?;
        Ok(path)
    }

    /// Write `.replen/projects.toml`, the project registry.
    fn manifest(&self, body: &str) -> Result<(), Box<dyn std::error::Error>> {
        std::fs::write(
            self.root
                .path()
                .join(replen_base::replen_workspace::manifest_path()),
            body,
        )?;
        Ok(())
    }

    /// Write one `.replen/projects/*.toml` fragment.
    fn fragment(&self, name: &str, body: &str) -> Result<(), Box<dyn std::error::Error>> {
        let directory = self
            .root
            .path()
            .join(replen_base::replen_workspace::fragments_path());
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(name), body)?;
        Ok(())
    }

    /// Load the workspace.
    fn load(&self) -> Result<Registry, WorkspaceError> {
        Registry::load(&self.root)
    }
}

/// The id of the project a path belongs to.
fn owner<'a>(registry: &'a Registry, path: &Path) -> Result<&'a str, Box<dyn std::error::Error>> {
    let project = registry
        .by_path(path)
        .ok_or_else(|| format!("no project owns {}", path.display()))?;
    Ok(project.id().as_str())
}

/// A manifest declaring two sibling projects.
fn two_projects() -> String {
    r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust", "python"]
"#
    .to_owned()
}

#[test]
fn two_projects_indexed() -> TestResult {
    let scratch = Scratch::new("two-projects")?;
    scratch.dir("alpha/src")?;
    scratch.dir("beta/src")?;
    let alpha_file = scratch.file("alpha/src/lib.rs")?;
    let beta_file = scratch.file("beta/src/main.py")?;
    scratch.manifest(&two_projects())?;

    let registry = scratch.load()?;

    assert_eq!(registry.projects().count(), 2);
    assert_eq!(owner(&registry, &alpha_file)?, "alpha");
    assert_eq!(owner(&registry, &beta_file)?, "beta");

    // Separate identities are the point: two projects with the same relative
    // file name must not answer with the same project, or their symbol
    // identities would be the same symbol.
    let alpha = registry
        .get(&ProjectId::new("alpha")?)
        .ok_or("alpha is declared")?;
    let beta = registry
        .get(&ProjectId::new("beta")?)
        .ok_or("beta is declared")?;
    assert_ne!(alpha.id(), beta.id());
    assert_eq!(alpha.name(), "Alpha");
    assert_eq!(beta.languages().len(), 2);

    // A path outside every project is not project content.
    assert!(
        registry
            .by_path(&scratch.root().join(WORKSPACE_MARKER))
            .is_none()
    );
    Ok(())
}

#[test]
fn a_nested_root_resolves_to_the_inner_project() -> TestResult {
    let scratch = Scratch::new("three-levels")?;
    scratch.dir("outer")?;
    scratch.dir("outer/middle")?;
    scratch.dir("outer/middle/inner")?;
    let outer_file = scratch.file("outer/top.rs")?;
    let middle_file = scratch.file("outer/middle/mid.rs")?;
    let inner_file = scratch.file("outer/middle/inner/deep.rs")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "outer"
name = "Outer"
root = "outer"
languages = ["rust"]

[[project]]
id = "middle"
name = "Middle"
root = "outer/middle"
languages = ["rust"]
parent = "outer"

[[project]]
id = "inner"
name = "Inner"
root = "outer/middle/inner"
languages = ["rust"]
parent = "middle"
"#,
    )?;

    let registry = scratch.load()?;
    assert_eq!(registry.projects().count(), 3);

    // The rule under test: the longest matching root wins, at every level.
    assert_eq!(owner(&registry, &outer_file)?, "outer");
    assert_eq!(owner(&registry, &middle_file)?, "middle");
    assert_eq!(owner(&registry, &inner_file)?, "inner");

    // A directory resolves to the project rooted at it, and the parent link is
    // the declared one.
    assert_eq!(
        owner(&registry, &scratch.root().join("outer/middle"))?,
        "middle"
    );
    let inner = registry
        .get(&ProjectId::new("inner")?)
        .ok_or("inner exists")?;
    assert_eq!(
        inner.parent().map(ProjectId::as_str),
        Some("middle"),
        "the inner project's parent is the nearest enclosing project"
    );
    Ok(())
}

#[test]
fn an_unknown_language_is_a_typed_error() -> TestResult {
    let scratch = Scratch::new("bad-language")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["not a language"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a bad language must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::InvalidLanguage {
                project,
                language,
                ..
            } if project == "one" && language == "not a language"
        ),
        "unexpected: {error}"
    );
    assert_eq!(error.code(), "schema.invalid");
    assert_eq!(error.class(), "terminal");
    assert!(
        error.to_string().contains("not a language"),
        "the refusal names the value: {error}"
    );
    Ok(())
}

#[test]
fn a_moved_project_keeps_its_id() -> TestResult {
    let scratch = Scratch::new("moved")?;
    let before = scratch.dir("before")?;
    let file = scratch.file("before/src/lib.rs")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "before"
languages = ["rust"]
"#,
    )?;

    let first = scratch.load()?;
    let original = first.get(&ProjectId::new("core")?).ok_or("core exists")?;
    let id_before = original.id().clone();
    assert_eq!(owner(&first, &file)?, "core");
    let canonical_before = std::fs::canonicalize(&before)?;
    assert_eq!(original.root(), canonical_before);

    // Move the tree and repoint the manifest. The id is declared, not derived,
    // so nothing that is keyed by it changes.
    std::fs::rename(&before, scratch.root().join("after"))?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "after"
languages = ["rust"]
"#,
    )?;

    let second = scratch.load()?;
    let moved = second.get(&id_before).ok_or("the id survives the move")?;
    assert_eq!(moved.id(), &id_before);
    let moved_file = scratch.root().join("after/src/lib.rs");
    assert_eq!(owner(&second, &moved_file)?, "core");

    // The path really changed, so this is a move and not a coincidence.
    assert_ne!(original.root(), moved.root());
    Ok(())
}

#[test]
fn a_duplicate_id_across_fragments_is_refused() -> TestResult {
    let scratch = Scratch::new("duplicate-id")?;
    scratch.dir("one")?;
    scratch.dir("two")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "one"
languages = ["rust"]
"#,
    )?;
    scratch.fragment(
        "core.toml",
        r#"id = "core"
name = "Core again"
root = "two"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a duplicate id must be refused, not merged last-wins")?;
    assert!(
        matches!(&error, WorkspaceError::DuplicateId { id, .. } if id == "core"),
        "unexpected: {error}"
    );
    // Both files are named, so the operator knows which two to reconcile.
    assert!(error.to_string().contains("projects.toml"), "{error}");
    assert!(error.to_string().contains("core.toml"), "{error}");
    Ok(())
}

#[test]
fn a_fragment_declares_a_project() -> TestResult {
    let scratch = Scratch::new("fragment")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
"#,
    )?;
    scratch.fragment(
        "beta.toml",
        r#"id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
ignore = ["target/**"]
build = ["cargo"]
default_branch = "main"
"#,
    )?;

    let registry = scratch.load()?;
    assert_eq!(registry.projects().count(), 2);
    let beta = registry
        .get(&ProjectId::new("beta")?)
        .ok_or("beta exists")?;
    assert_eq!(beta.ignore(), ["target/**"]);
    assert_eq!(beta.build(), ["cargo"]);
    assert_eq!(beta.default_branch(), Some("main"));
    // The id in the document is authoritative, so the file name is not the id.
    assert!(beta.origin().ends_with("beta.toml"));
    Ok(())
}

#[test]
fn nesting_without_a_declared_parent_is_refused() -> TestResult {
    let scratch = Scratch::new("undeclared-nesting")?;
    scratch.dir("outer")?;
    scratch.dir("outer/inner")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "outer"
name = "Outer"
root = "outer"
languages = ["rust"]

[[project]]
id = "inner"
name = "Inner"
root = "outer/inner"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("an undeclared nested root must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::UndeclaredNesting {
                id,
                enclosing,
                ..
            } if id == "inner" && enclosing == "outer"
        ),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_parent_that_is_not_the_nearest_is_refused() -> TestResult {
    let scratch = Scratch::new("wrong-parent")?;
    scratch.dir("outer")?;
    scratch.dir("outer/middle")?;
    scratch.dir("outer/middle/inner")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "outer"
name = "Outer"
root = "outer"
languages = ["rust"]

[[project]]
id = "middle"
name = "Middle"
root = "outer/middle"
languages = ["rust"]
parent = "outer"

[[project]]
id = "inner"
name = "Inner"
root = "outer/middle/inner"
languages = ["rust"]
parent = "outer"
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a parent that skips a level must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::ParentIsNotNearest {
                id,
                declared,
                nearest,
            } if id == "inner" && declared == "outer" && nearest == "middle"
        ),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn two_projects_on_one_root_are_refused() -> TestResult {
    let scratch = Scratch::new("one-root")?;
    scratch.dir("shared")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "first"
name = "First"
root = "shared"
languages = ["rust"]

[[project]]
id = "second"
name = "Second"
root = "shared"
languages = ["python"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("one root cannot be two projects")?;
    assert!(
        matches!(&error, WorkspaceError::DuplicateRoot { first, second, .. }
            if (first == "first" && second == "second")
                || (first == "second" && second == "first")),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_symlink_that_lands_inside_another_project_is_caught() -> TestResult {
    let scratch = Scratch::new("symlink")?;
    scratch.dir("outer/real")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "outer"
name = "Outer"
root = "outer"
languages = ["rust"]

[[project]]
id = "linked"
name = "Linked"
root = "alias"
languages = ["rust"]
"#,
    )?;
    std::os::unix::fs::symlink(
        scratch.root().join("outer/real"),
        scratch.root().join("alias"),
    )?;

    // Roots are canonicalised on load, so the alias is seen where it really
    // lands: inside `outer`, without a declared parent.
    let error = scratch
        .load()
        .err()
        .ok_or("a symlinked root must be judged by its target")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::UndeclaredNesting {
                id,
                enclosing,
                ..
            } if id == "linked" && enclosing == "outer"
        ),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_workspace_with_no_projects_names_replen_init() -> TestResult {
    let scratch = Scratch::new("empty")?;
    scratch.manifest("version = \"1.0\"\n")?;

    let error = scratch
        .load()
        .err()
        .ok_or("an empty workspace must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::NoProjects { .. }),
        "unexpected: {error}"
    );
    let rendered = error.to_string();
    assert!(rendered.contains("replen init"), "{rendered}");
    assert!(rendered.contains("projects.toml"), "{rendered}");
    Ok(())
}

#[test]
fn an_unknown_key_in_a_project_is_refused() -> TestResult {
    let scratch = Scratch::new("unknown-key")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
langauges = ["python"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("an unknown key must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::Invalid { .. }),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("langauges"), "{error}");
    Ok(())
}

#[test]
fn a_version_this_build_cannot_read_is_refused() -> TestResult {
    let scratch = Scratch::new("version")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "2.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a foreign major version must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::Version { .. }),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_missing_root_and_a_root_outside_the_workspace_are_refused() -> TestResult {
    let missing = Scratch::new("missing-root")?;
    missing.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "absent"
languages = ["rust"]
"#,
    )?;
    let error = missing
        .load()
        .err()
        .ok_or("a missing root must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::RootMissing { id, .. } if id == "one"),
        "unexpected: {error}"
    );

    let outside = Scratch::new("outside-root")?;
    outside.dir("inside")?;
    let elsewhere = TempDir::new("outside-root")?;
    outside.manifest(&format!(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "{}"
languages = ["rust"]
"#,
        elsewhere.path().display()
    ))?;
    let error = outside
        .load()
        .err()
        .ok_or("a root outside the workspace must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::RootOutsideWorkspace { id, .. } if id == "one"),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn lookup_by_language_returns_every_declaring_project() -> TestResult {
    let scratch = Scratch::new("by-language")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(&two_projects())?;

    let registry = scratch.load()?;
    let rust = registry.by_language(&Language::new("rust")?);
    let ids: Vec<&str> = rust.iter().map(|project| project.id().as_str()).collect();
    assert_eq!(ids, ["alpha", "beta"]);

    let python = registry.by_language(&Language::new("python")?);
    assert_eq!(python.len(), 1);
    assert_eq!(python[0].id().as_str(), "beta");

    assert!(
        registry.by_language(&Language::new("haskell")?).is_empty(),
        "a language no project declares matches nothing"
    );

    // A language name is a vocabulary word, so case does not create a second
    // language.
    assert_eq!(
        registry.by_language(&Language::new("Rust")?).len(),
        rust.len()
    );
    Ok(())
}

#[test]
fn a_duplicate_language_in_one_project_is_declared_once() -> TestResult {
    let scratch = Scratch::new("duplicate-language")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust", "Rust", "rust"]
"#,
    )?;

    let registry = scratch.load()?;
    let project = registry.get(&ProjectId::new("one")?).ok_or("one exists")?;
    assert_eq!(project.languages().len(), 1);
    Ok(())
}

#[test]
fn this_repository_manifest_is_a_valid_example() -> TestResult {
    // The manifest in this checkout is the format's first real instance, so it
    // is read the same way a workspace would read it. A change that makes the
    // documented example invalid fails here rather than in a lane that adopts
    // the format later.
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-workspace"))
        .join("..")
        .join("..");
    let registry = Registry::load(&root)?;
    let project = registry
        .get(&ProjectId::new("replen")?)
        .ok_or("the workspace declares the replen project")?;
    assert_eq!(project.name(), "replen");
    assert!(
        project.languages().contains(&Language::new("rust")?),
        "the tree is Rust"
    );
    assert_eq!(project.default_branch(), Some("main"));
    // The derived and live directories are excluded, or the tree would index
    // itself.
    assert!(project.ignore().contains(&"target/**".to_owned()));
    assert!(
        project
            .ignore()
            .contains(&format!("{WORKSPACE_MARKER}/worktrees/**"))
    );
    Ok(())
}

#[test]
fn a_workspace_without_a_manifest_names_replen_init() -> TestResult {
    // A `.replen/` with no manifest is a workspace that was never initialised. The
    // answer is the same as for an empty one: run `replen init`, not a bare read
    // error the operator has to interpret.
    let scratch = Scratch::new("no-manifest")?;
    let error = scratch
        .load()
        .err()
        .ok_or("a missing manifest must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::NoProjects { .. }),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("replen init"), "{error}");
    Ok(())
}

#[test]
fn a_settings_table_in_the_registry_is_refused() -> TestResult {
    // The registry is its own file, so it can be strict all the way up. A
    // settings table written here by mistake is a refusal that says where it
    // belongs - it is never tolerated as "someone else's table", which is what
    // a shared file would have forced and what would have let a setting be
    // silently ignored.
    let scratch = Scratch::new("foreign-table")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]

[git]
history = "rebase"
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a settings table in the registry must be refused")?;
    let rendered = error.to_string();
    assert!(rendered.contains("git"), "{rendered}");
    assert!(rendered.contains("workspace.toml"), "{rendered}");
    assert!(matches!(&error, WorkspaceError::Invalid { .. }), "{error}");
    Ok(())
}

#[test]
fn the_registry_and_the_settings_file_are_separate() -> TestResult {
    // The settings file may sit beside the registry carrying tables this crate
    // has never heard of. It is not read here, so it cannot be a refusal here,
    // and the registry is found under its own name.
    let scratch = Scratch::new("split-files")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
"#,
    )?;
    std::fs::write(
        scratch.root().join(WORKSPACE_MARKER).join("workspace.toml"),
        "version = \"1.0\"\n\n[workspace]\nname = \"replen\"\nstate_dir = \"~/.local/state/replen\"\n",
    )?;

    let registry = scratch.load()?;
    assert_eq!(registry.projects().count(), 1);
    assert_eq!(
        registry.get(&ProjectId::new("one")?).map(Project::name),
        Some("One")
    );
    Ok(())
}

/// The dependencies of one project, by id.
fn dependencies(registry: &Registry, id: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let project = registry
        .get(&ProjectId::new(id)?)
        .ok_or_else(|| format!("project {id} is declared"))?;
    Ok(project
        .depends_on()
        .iter()
        .map(ToString::to_string)
        .collect())
}

#[test]
fn depends_on_names_a_project_and_is_not_containment() -> TestResult {
    // Two sibling checkouts where one uses the other. Before `depends_on` there
    // was no way to say this: `parent` means containment, and these two roots
    // contain neither the other nor anything else.
    let scratch = Scratch::new("depends-on")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["beta"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
"#,
    )?;

    let registry = scratch.load()?;
    assert_eq!(dependencies(&registry, "alpha")?, ["beta"]);
    // A dependency is one-directional: declaring it on `alpha` does not make
    // `beta` depend on `alpha`, and it is not a nesting either.
    assert_eq!(dependencies(&registry, "beta")?, Vec::<String>::new());
    assert_eq!(
        registry
            .get(&ProjectId::new("alpha")?)
            .and_then(|p| p.parent()),
        None,
        "a dependency is not a containment, so `parent` stays empty"
    );
    Ok(())
}

#[test]
fn depends_on_is_declared_once_and_sorted() -> TestResult {
    let scratch = Scratch::new("depends-on-order")?;
    for name in ["alpha", "beta", "gamma"] {
        scratch.dir(name)?;
    }
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["gamma", "beta", "gamma"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]

[[project]]
id = "gamma"
name = "Gamma"
root = "gamma"
languages = ["rust"]
"#,
    )?;

    // Sorted, so two manifests that declare the same dependencies in different
    // orders produce the same graph, and the same fact written twice is one
    // dependency.
    assert_eq!(dependencies(&scratch.load()?, "alpha")?, ["beta", "gamma"]);
    Ok(())
}

#[test]
fn depends_on_crosses_a_fragment() -> TestResult {
    // The declaration is read from wherever the project is declared, so a
    // workspace split across fragments keeps its edges.
    let scratch = Scratch::new("depends-on-fragment")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
"#,
    )?;
    scratch.fragment(
        "beta.toml",
        r#"id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
depends_on = ["alpha"]
"#,
    )?;

    assert_eq!(dependencies(&scratch.load()?, "beta")?, ["alpha"]);
    Ok(())
}

#[test]
fn depends_on_an_undeclared_project_is_refused() -> TestResult {
    // `bet` is a typo for `beta`. Silently dropping it would leave a workspace
    // whose graph is missing an edge and looks complete, which is the failure
    // this refusal exists to prevent.
    let scratch = Scratch::new("depends-on-unknown")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["bet"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a dependency on an undeclared project must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::UnknownDependency { id, dependency, .. }
                if id == "alpha" && dependency == "bet"
        ),
        "unexpected: {error}"
    );
    // The refusal names the file, the project and the missing id, so the
    // operator knows which of the three to change.
    let rendered = error.to_string();
    assert!(rendered.contains("projects.toml"), "{rendered}");
    assert!(rendered.contains("`alpha`"), "{rendered}");
    assert!(rendered.contains("`bet`"), "{rendered}");
    assert_eq!(
        error.path().map(|path| path.ends_with("projects.toml")),
        Some(true)
    );
    Ok(())
}

#[test]
fn depends_on_an_id_that_is_not_a_slug_is_refused() -> TestResult {
    let scratch = Scratch::new("depends-on-slug")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["Beta"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a dependency that is not a slug must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "depends_on"),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("Beta"), "{error}");
    Ok(())
}

#[test]
fn depends_on_a_pinned_revision_is_refused() -> TestResult {
    // The form a reader coming from a package manager expects, and the one this
    // harness cannot honour: there is no package version to check a pin
    // against. It is refused rather than accepted and resolved at HEAD anyway,
    // which would report a pin nobody verified.
    let scratch = Scratch::new("depends-on-pinned")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = [{ project = "beta", rev = "0f1e2d3" }]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a pinned revision must be refused, not ignored")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "depends_on"),
        "unexpected: {error}"
    );
    let rendered = error.to_string();
    assert!(
        rendered.contains("rev"),
        "the refusal names the pin: {rendered}"
    );
    assert!(
        rendered.contains("HEAD"),
        "the refusal says what a dependency resolves against: {rendered}"
    );
    Ok(())
}

#[test]
fn a_cycle_is_refused() -> TestResult {
    // `alpha -> beta -> alpha`. Resolution follows dependencies, so this is not
    // an order to resolve in: it is a walk that never ends.
    let scratch = Scratch::new("cycle")?;
    scratch.dir("alpha")?;
    scratch.dir("beta")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["beta"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
depends_on = ["alpha"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a dependency cycle must be refused")?;
    let WorkspaceError::DependencyCycle { cycle, .. } = &error else {
        return Err(format!("unexpected: {error}").into());
    };
    assert_eq!(*cycle, ["alpha", "beta", "alpha"]);
    assert!(
        error.to_string().contains("alpha -> beta -> alpha"),
        "the refusal names the cycle: {error}"
    );
    Ok(())
}

#[test]
fn a_cycle_is_refused_naming_every_project() -> TestResult {
    // A cycle long enough that a message naming only the edge it closed on
    // would be useless: `alpha -> beta -> gamma -> alpha`.
    let scratch = Scratch::new("long-cycle")?;
    for name in ["alpha", "beta", "gamma"] {
        scratch.dir(name)?;
    }
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["beta"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
depends_on = ["gamma"]

[[project]]
id = "gamma"
name = "Gamma"
root = "gamma"
languages = ["rust"]
depends_on = ["alpha"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a three-project cycle must be refused")?;
    let rendered = error.to_string();
    assert!(
        rendered.contains("alpha -> beta -> gamma -> alpha"),
        "{rendered}"
    );
    Ok(())
}

#[test]
fn depends_on_a_shared_dependency_is_not_a_cycle() -> TestResult {
    // A diamond: `app -> alpha`, `app -> beta`, and both depend on `core`.
    // Meeting `core` twice is a shared dependency, not a loop, and a walk that
    // treated a visited project as a cycle would refuse this legal graph.
    let scratch = Scratch::new("diamond")?;
    for name in ["app", "alpha", "beta", "core"] {
        scratch.dir(name)?;
    }
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "app"
name = "App"
root = "app"
languages = ["rust"]
depends_on = ["alpha", "beta"]

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
depends_on = ["core"]

[[project]]
id = "beta"
name = "Beta"
root = "beta"
languages = ["rust"]
depends_on = ["core"]

[[project]]
id = "core"
name = "Core"
root = "core"
languages = ["rust"]
"#,
    )?;

    let registry = scratch.load()?;
    assert_eq!(dependencies(&registry, "app")?, ["alpha", "beta"]);
    assert_eq!(dependencies(&registry, "alpha")?, ["core"]);
    assert_eq!(dependencies(&registry, "beta")?, ["core"]);
    Ok(())
}

#[test]
fn a_self_dependency_is_refused_with_its_own_message() -> TestResult {
    let scratch = Scratch::new("self-dependency")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
depends_on = ["one"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a project that depends on itself must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::SelfDependency { id, .. } if id == "one"),
        "unexpected: {error}"
    );
    // Its own message, not a one-project cycle: the operator fixes a line, not
    // a graph.
    let rendered = error.to_string();
    assert!(rendered.contains("itself"), "{rendered}");
    Ok(())
}

// --- K3.1 attestation rework: one test per guard -------------------------
//
// Each test below is the witness for exactly one refusal arm or one documented
// behaviour. The check for every one of them is: remove the arm in a fresh
// copy, clean the crate, and the test must go red. A test that still passes
// when its arm is gone is not a test.

#[test]
fn a_root_that_is_a_regular_file_is_refused() -> TestResult {
    // A root that exists but is not a directory is not a project root. Without
    // the is_dir check this loads cleanly, which is the shape the registry
    // exists to refuse: a project whose files can never be walked.
    let scratch = Scratch::new("file-root")?;
    scratch.file("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a root that is a regular file must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::RootNotDirectory { id, .. } if id == "one"),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("not a directory"), "{error}");
    Ok(())
}

#[test]
fn an_unknown_parent_is_refused() -> TestResult {
    // `parent = "ghost"` names a project the workspace does not declare. It is
    // a typo, and silently dropping it would describe a nesting the paths do
    // not have.
    let scratch = Scratch::new("unknown-parent")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
parent = "ghost"
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a parent that no project declares must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::UnknownParent { id, parent } if id == "one" && parent == "ghost"
        ),
        "unexpected: {error}"
    );
    assert!(error.to_string().contains("ghost"), "{error}");
    Ok(())
}

#[test]
fn a_parent_that_does_not_contain_the_child_is_refused() -> TestResult {
    // Two siblings, where one claims the other as its parent. The declared
    // parent's root does not contain the child's root, so the containment the
    // word "parent" claims is false.
    let scratch = Scratch::new("parent-does-not-contain")?;
    scratch.dir("child")?;
    scratch.dir("sibling")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "child"
name = "Child"
root = "child"
languages = ["rust"]
parent = "sibling"

[[project]]
id = "sibling"
name = "Sibling"
root = "sibling"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a parent that does not contain the child must be refused")?;
    assert!(
        matches!(
            &error,
            WorkspaceError::ParentDoesNotContain { id, parent, .. }
                if id == "child" && parent == "sibling"
        ),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_project_that_names_itself_as_parent_is_refused_with_its_own_message() -> TestResult {
    // A project whose parent is itself. Without its own arm this falls through
    // to "the parent does not contain the child" - true, but not the reason:
    // the operator wrote a loop, not a misplaced root.
    let scratch = Scratch::new("self-parent")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
parent = "one"
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a project that is its own parent must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::SelfParent { id } if id == "one"),
        "unexpected: {error}"
    );
    // The named message, not a different refusal that happens to fit.
    let rendered = error.to_string();
    assert!(
        rendered.contains("declares itself as its parent"),
        "{rendered}"
    );
    Ok(())
}

#[test]
fn a_project_with_no_language_is_refused() -> TestResult {
    // An empty language list is a project that cannot be indexed. It is refused
    // rather than accepted as "no languages", which would make it invisible to
    // every extractor while still looking declared.
    let scratch = Scratch::new("no-languages")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = []
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a project with no language must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "languages"),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_project_with_an_empty_name_is_refused() -> TestResult {
    let scratch = Scratch::new("empty-name")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = ""
root = "one"
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("an empty name must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "name"),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn an_empty_default_branch_is_refused() -> TestResult {
    let scratch = Scratch::new("empty-branch")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
default_branch = ""
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("an empty default branch must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "default_branch"),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_project_with_an_empty_root_is_refused() -> TestResult {
    // An empty root would resolve to the workspace itself, silently making the
    // whole tree one project. It is a missing value, not a root.
    let scratch = Scratch::new("empty-root")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = ""
languages = ["rust"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("an empty root must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, .. } if *field == "root"),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn an_empty_pattern_in_ignore_or_build_is_refused() -> TestResult {
    // An empty glob matches nothing, so it is removed rather than kept: a
    // policy entry that cannot fire looks like a policy that did.
    for (field, body) in [
        (
            "ignore",
            r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
ignore = [""]
"#,
        ),
        (
            "build",
            r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
build = [""]
"#,
        ),
    ] {
        let scratch = Scratch::new(&format!("empty-pattern-{field}"))?;
        scratch.dir("one")?;
        scratch.manifest(body)?;
        let error = scratch
            .load()
            .err()
            .ok_or_else(|| format!("an empty {field} entry must be refused"))?;
        assert!(
            matches!(&error, WorkspaceError::InvalidField { field: got, .. } if *got == field),
            "unexpected for {field}: {error}"
        );
    }
    Ok(())
}

#[test]
fn a_non_ascii_pattern_is_refused() -> TestResult {
    let scratch = Scratch::new("non-ascii-pattern")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
ignore = ["café/**"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a non-ASCII glob must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, reason, .. } if *field == "ignore" && reason.contains("ASCII")),
        "unexpected: {error}"
    );
    Ok(())
}

#[test]
fn a_pattern_carrying_whitespace_is_refused() -> TestResult {
    let scratch = Scratch::new("whitespace-pattern")?;
    scratch.dir("one")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "one"
name = "One"
root = "one"
languages = ["rust"]
ignore = ["target dir/**"]
"#,
    )?;

    let error = scratch
        .load()
        .err()
        .ok_or("a glob with whitespace must be refused")?;
    assert!(
        matches!(&error, WorkspaceError::InvalidField { field, reason, .. } if *field == "ignore" && reason.contains("whitespace")),
        "unexpected: {error}"
    );
    Ok(())
}

/// The two files a duplicate-id refusal names, by file name.
fn duplicate_pair(scratch: &Scratch) -> Result<(String, String), Box<dyn std::error::Error>> {
    let error = scratch
        .load()
        .err()
        .ok_or("a duplicate id across fragments must be refused")?;
    let WorkspaceError::DuplicateId { first, second, .. } = error else {
        return Err(format!("unexpected: {error}").into());
    };
    let name = |path: &Path| {
        path.file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned())
    };
    Ok((name(&first), name(&second)))
}

#[test]
fn fragments_are_read_in_file_name_order_so_a_duplicate_is_stable() -> TestResult {
    // Fragments are sorted by file name, so the *refusal* is stable: the first
    // and second file a duplicate names never depend on the order read_dir
    // happened to return. The files are created later-name-first, so a
    // directory that follows insertion order is unsorted; a directory that
    // follows a hash is unsorted for these names too. Loading the same
    // workspace twice must name the same pair both times, and the pair must be
    // the file-name order.
    let scratch = Scratch::new("fragment-order")?;
    scratch.dir("root-a")?;
    scratch.dir("root-b")?;
    scratch.manifest("version = \"1.0\"\n")?;
    scratch.fragment(
        "beta.toml",
        r#"id = "core"
name = "Beta"
root = "root-b"
languages = ["rust"]
"#,
    )?;
    scratch.fragment(
        "alpha.toml",
        r#"id = "core"
name = "Alpha"
root = "root-a"
languages = ["rust"]
"#,
    )?;

    let first = duplicate_pair(&scratch)?;
    let second = duplicate_pair(&scratch)?;
    assert_eq!(first, second, "the same workspace yields the same refusal");
    assert_eq!(
        first,
        ("alpha.toml".to_owned(), "beta.toml".to_owned()),
        "the refusal names the fragments in file-name order"
    );
    Ok(())
}

#[test]
fn a_symlinked_path_is_attributed_to_where_it_really_lands() -> TestResult {
    // A path reached through a symlink is attributed by its real location, not
    // its spelling. Without the canonicalisation the alias is credited to the
    // outer project, and every file it links to is attributed to the wrong
    // owner.
    let scratch = Scratch::new("symlinked-path")?;
    scratch.dir("outer/inner")?;
    scratch.file("outer/inner/file.rs")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "outer"
name = "Outer"
root = "outer"
languages = ["rust"]

[[project]]
id = "inner"
name = "Inner"
root = "outer/inner"
languages = ["rust"]
parent = "outer"
"#,
    )?;
    std::os::unix::fs::symlink(
        scratch.root().join("outer/inner"),
        scratch.root().join("outer/link"),
    )?;

    let registry = scratch.load()?;
    let through_link = scratch.root().join("outer/link/file.rs");
    assert_eq!(
        owner(&registry, &through_link)?,
        "inner",
        "a symlinked path belongs to the project it lands in"
    );
    Ok(())
}

#[test]
fn a_workspace_relative_path_is_resolved() -> TestResult {
    // A relative path is read against the workspace root, not the process's
    // working directory. Every other by_path call in this suite hands an
    // absolute path, so this is the only test of the relative branch.
    let scratch = Scratch::new("relative-path")?;
    scratch.dir("alpha/src")?;
    scratch.file("alpha/src/lib.rs")?;
    scratch.manifest(
        r#"version = "1.0"

[[project]]
id = "alpha"
name = "Alpha"
root = "alpha"
languages = ["rust"]
"#,
    )?;

    let registry = scratch.load()?;
    assert_eq!(owner(&registry, Path::new("alpha/src/lib.rs"))?, "alpha");
    // A relative path outside every project is still not project content.
    assert!(
        registry.by_path(Path::new("elsewhere/lib.rs")).is_none(),
        "a relative path outside every project has no owner"
    );
    Ok(())
}
