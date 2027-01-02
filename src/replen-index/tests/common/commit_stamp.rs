// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored index test support.

use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_graph::{
    OccurrenceDraft, OccurrenceRole, ProjectKey, Provenance, Range, SymbolDraft, SymbolKind,
};
use replen_base::replen_index::{Extraction, Extractor, IndexError, RawReference, Source};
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

    /// The workspace root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The graph key of the `core` project.
    pub fn core() -> Result<ProjectKey, Box<dyn Error>> {
        Ok(ProjectKey::parse("core")?)
    }
}
/// The extractor seam's trivial implementation.
///
/// One symbol per `sym <name>` line, one test per `test <name>` line, one
/// reference per `ref <from> <to>`, one import per `import <path>`. The version
/// is a field so a test can hand the same workspace to a second extractor whose
/// rules changed. The `test` shape exists so a test of the *indexer* can produce
/// a graph `tests_of` answers about without parsing source: the loop is what
/// these files prove, and `real_pass.rs` runs the same loop with the real
/// `OutlineExtractor`.
pub struct Lines {
    version: String,
}

impl Lines {
    /// An extractor reporting `version`.
    pub fn new(version: &str) -> Self {
        Self {
            version: version.to_owned(),
        }
    }
}

impl Extractor for Lines {
    fn version(&self) -> &str {
        &self.version
    }

    fn extract(&self, source: &Source<'_>) -> Result<Extraction, IndexError> {
        let mut found = Extraction::default();
        for (index, line) in source.text.lines().enumerate() {
            let line_number = u32::try_from(index).unwrap_or(0);
            let mut words = line.split_whitespace();
            match words.next() {
                Some("sym" | "test") => {
                    let kind = if line.starts_with("test") {
                        SymbolKind::Test
                    } else {
                        SymbolKind::Function
                    };
                    let Some(name) = words.next() else {
                        continue;
                    };
                    let range = Range::point(line_number, 0);
                    let symbol = SymbolDraft::new(
                        source.project,
                        replen_base::replen_graph::local_key(source.path, name),
                        name,
                        kind,
                        source.path,
                        range,
                    )?;
                    let occurrence = OccurrenceDraft::new(
                        source.project,
                        source.path,
                        symbol.symbol_ref()?,
                        OccurrenceRole::Definition,
                        range,
                        Provenance::TreeSitter,
                    )?;
                    found.occurrences.push(occurrence);
                    found.symbols.push(symbol);
                }
                Some("ref") => {
                    let (Some(from), Some(to)) = (words.next(), words.next()) else {
                        continue;
                    };
                    found.references.push(RawReference {
                        src: replen_base::replen_graph::local_key(source.path, from),
                        target: to.to_owned(),
                        kind: replen_base::replen_graph::EdgeKind::Calls,
                        line: line_number,
                    });
                }
                Some("import") => {
                    if let Some(path) = words.next() {
                        found.imports.push(path.to_owned());
                    }
                }
                _ => {}
            }
        }
        Ok(found)
    }
}
