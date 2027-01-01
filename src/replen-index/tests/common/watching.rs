// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored index test support.

use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_workspace::Registry;

/// What a test returns.
pub type TestResult = Result<(), Box<dyn Error>>;

/// A directory that deletes itself when the test ends.
///
/// The root and the removal rule belong to [`replen_base::replen_testkit::TempDir`]: this is a
/// wrapper, not a second implementation, so a fixture cannot end up in `/tmp`
/// again and a cleanup that fails fails the test. What it adds is the two file
/// helpers the indexer's tests need.
pub struct TempDir {
    dir: replen_base::replen_testkit::TempDir,
}

impl TempDir {
    /// Create a directory named after `label`.
    pub fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            dir: replen_base::replen_testkit::TempDir::new(label)?,
        })
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A path inside the directory.
    pub fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Write a file, creating its directory.
    pub fn write(
        &self,
        relative: &str,
        contents: impl AsRef<[u8]>,
    ) -> Result<PathBuf, Box<dyn Error>> {
        let path = self.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
        Ok(path)
    }
}

/// A workspace with one project, `core`, and its registry loaded.
pub struct Fixture {
    /// The temporary directory, removed on drop.
    pub dir: TempDir,
    /// The loaded registry.
    pub registry: Registry,
}

/// The project registry the fixtures declare.
///
/// Two projects, one inside the other, because the rule that matters is that the
/// inner project owns its own files and the outer project's walk stops at its
/// root. `ignore` carries one pattern so the workspace ignore list is exercised
/// from the manifest as well as from the settings.
pub const MANIFEST: &str = r#"
version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "core"
languages = ["rust"]
ignore = ["generated/**"]

[[project]]
id = "inner"
name = "Inner"
root = "core/inner"
languages = ["rust"]
parent = "core"
"#;

impl Fixture {
    /// Build a workspace whose `core` project holds the given files.
    ///
    /// Paths are project-relative to `core`, except a path starting with `inner/`
    /// which lands in the nested project.
    pub fn with(files: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        Self::with_manifest(files, MANIFEST)
    }

    /// A fixture whose registry is `manifest`.
    ///
    /// `nested` creates `core/inner/src`, which the two-project manifest needs
    /// and the multi-language one does not: a project root that is not a
    /// directory is refused by the registry.
    pub fn with_manifest(files: &[(&str, &str)], manifest: &str) -> Result<Self, Box<dyn Error>> {
        let dir = TempDir::new("fixture")?;
        dir.write(&format!("{WORKSPACE_MARKER}/projects.toml"), manifest)?;
        for (relative, contents) in files {
            dir.write(&format!("core/{relative}"), contents)?;
        }
        // A `.gitignore` in the project, so the walk's gitignore handling is
        // exercised by the same fixture every test uses.
        dir.write("core/.gitignore", "ignored/\n")?;
        // The nested project's root must exist even when no test puts a file in
        // it: the registry refuses a root that is not a directory. Its `src/`
        // directory exists too, because a file created inside a directory that
        // was created in the same instant can be missed by a recursive watch -
        // the platform adds the watch for a new directory a moment after the
        // directory appears.
        std::fs::create_dir_all(dir.join("core/inner/src"))?;
        let registry = Registry::load(dir.path())?;
        Ok(Self { dir, registry })
    }

    /// Write a file into the `core` project.
    pub fn write(&self, relative: &str, contents: &str) -> Result<(), Box<dyn Error>> {
        self.dir.write(&format!("core/{relative}"), contents)?;
        Ok(())
    }
}
/// A workspace whose single project root **is** the workspace root.
///
/// The one shape a `.replen` test needs. With any other root, `.replen/` sits outside
/// every watched root and is dropped by the root match before the handler's own
/// predicate is consulted, which is exactly the blind spot that let a feedback
/// loop pass review.
pub struct RootFixture {
    /// The temporary directory, removed on drop.
    pub dir: TempDir,
    /// The loaded registry.
    pub registry: Registry,
}

/// The project registry a fixture declares when its project root is the
/// workspace root.
///
/// This is the shape this repository's own `.replen/projects.toml` has (`root =
/// "."`), and it is the only shape in which the workspace's `.replen/` is *inside*
/// a watched root. A fixture whose roots are `core` and `core/inner` cannot
/// test the `.replen` rule at all: `.replen/` is outside every root there, so the
/// handler's own predicate is never reached.
pub const ROOT_MANIFEST: &str = r#"
version = "1.0"

[[project]]
id = "self"
name = "Self"
root = "."
languages = ["rust"]
"#;

impl RootFixture {
    /// Build a workspace rooted at the fixture directory itself.
    ///
    /// Paths are relative to the workspace root, so `src/a.rs` lands in the
    /// project and `.replen/index/graph.db` lands in the derived-state directory.
    pub fn with(files: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        let dir = TempDir::new("root-fixture")?;
        dir.write(&format!("{WORKSPACE_MARKER}/projects.toml"), ROOT_MANIFEST)?;
        for (relative, contents) in files {
            dir.write(relative, contents)?;
        }
        // `.replen/index` exists before the watcher starts, the same way a real
        // workspace has it once the graph is open. A file created inside a
        // directory created in the same instant can be missed by a recursive
        // watch - the platform adds the watch for a new directory a moment after
        // the directory appears - and this test is about the handler's predicate,
        // not about that gap.
        std::fs::create_dir_all(dir.join(WORKSPACE_MARKER).join("index"))?;
        let registry = Registry::load(dir.path())?;
        Ok(Self { dir, registry })
    }

    /// Write a file, relative to the workspace root.
    pub fn write(&self, relative: &str, contents: &str) -> Result<(), Box<dyn Error>> {
        self.dir.write(relative, contents)?;
        Ok(())
    }
}
