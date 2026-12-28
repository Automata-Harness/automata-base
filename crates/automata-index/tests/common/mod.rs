//! Shared fixtures for the indexer's integration tests.
//!
//! Every workspace here is built from scratch under `/tmp/opencode` and removed
//! when the test ends, so nothing depends on the host's checkouts, its home
//! directory, or the order the tests run in. The paths are real files because
//! the registry canonicalises them and the walker reads them.
//!
//! Two doubles live here, and both exist for a stated reason:
//!
//! - [`Lines`] is the extractor seam's trivial implementation. It reads three
//!   line shapes, which is enough to produce definitions, references and imports
//!   without a grammar. `automata-extract` (K3.4) replaces it and nothing else in this
//!   crate changes.
//! - nothing else. The sink is a real [`Graph`], not a recorder: a test that
//!   asserts a prune was *requested* proves nothing about the rows, and the
//!   rows are the whole point of a deletion. `sink()` hands back the database so
//!   a test can query it afterwards.
//!
//! `dead_code` is allowed because each test file includes this module and uses a
//! different part of it.

#![allow(dead_code)]

use std::error::Error;
use std::path::{Path, PathBuf};

use automata_core::WORKSPACE_MARKER;
use automata_graph::{
    ClaimKind, ClaimSpec, ClaimState, CoverageStatus, Edge, EdgeKind, EdgeSource, Graph, NoteSpec,
    OccurrenceDraft, OccurrenceRole, ProjectKey, Provenance, Range, Snapshot, SymbolDraft,
    SymbolKind, SymbolRef, local_key,
};
use automata_index::{Extraction, Extractor, IndexError, RawReference, Source};
use automata_workspace::Registry;

/// What a test returns.
pub type TestResult = Result<(), Box<dyn Error>>;

/// A directory that deletes itself when the test ends.
///
/// The root and the removal rule belong to [`automata_testkit::TempDir`]: this is a
/// wrapper, not a second implementation, so a fixture cannot end up in `/tmp`
/// again and a cleanup that fails fails the test. What it adds is the two file
/// helpers the indexer's tests need.
pub struct TempDir {
    dir: automata_testkit::TempDir,
}

impl TempDir {
    /// Create a directory named after `label`.
    pub fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            dir: automata_testkit::TempDir::new(label)?,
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

    /// Remove a file.
    pub fn remove(&self, relative: &str) -> Result<(), Box<dyn Error>> {
        std::fs::remove_file(self.join(relative))?;
        Ok(())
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

/// The project registry a fixture declares when it needs every runner.
///
/// Discovery keeps only the languages a project declares, so a workspace that
/// proves the real extractor's three runner detections has to declare all
/// three. One project, because the graph is one workspace.
pub const MULTI_MANIFEST: &str = r#"
version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "core"
languages = ["rust", "python", "typescript"]
"#;

/// The project registry a fixture declares when its project root is the
/// workspace root.
///
/// This is the shape this repository's own `.automata/projects.toml` has (`root =
/// "."`), and it is the only shape in which the workspace's `.automata/` is *inside*
/// a watched root. A fixture whose roots are `core` and `core/inner` cannot
/// test the `.automata` rule at all: `.automata/` is outside every root there, so the
/// handler's own predicate is never reached.
pub const ROOT_MANIFEST: &str = r#"
version = "1.0"

[[project]]
id = "self"
name = "Self"
root = "."
languages = ["rust"]
"#;

impl Fixture {
    /// Build a workspace whose `core` project holds the given files.
    ///
    /// Paths are project-relative to `core`, except a path starting with `inner/`
    /// which lands in the nested project.
    pub fn with(files: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        Self::with_manifest(files, MANIFEST, true)
    }

    /// A fixture whose registry is `manifest`.
    ///
    /// `nested` creates `core/inner/src`, which the two-project manifest needs
    /// and the multi-language one does not: a project root that is not a
    /// directory is refused by the registry.
    pub fn with_manifest(
        files: &[(&str, &str)],
        manifest: &str,
        nested: bool,
    ) -> Result<Self, Box<dyn Error>> {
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
        if nested {
            std::fs::create_dir_all(dir.join("core/inner/src"))?;
        }
        let registry = Registry::load(dir.path())?;
        Ok(Self { dir, registry })
    }

    /// The workspace root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Write a file into the `core` project.
    pub fn write(&self, relative: &str, contents: &str) -> Result<(), Box<dyn Error>> {
        self.dir.write(&format!("core/{relative}"), contents)?;
        Ok(())
    }

    /// Remove a file from the `core` project.
    pub fn remove(&self, relative: &str) -> Result<(), Box<dyn Error>> {
        self.dir.remove(&format!("core/{relative}"))
    }

    /// The graph key of the `core` project.
    pub fn core() -> Result<ProjectKey, Box<dyn Error>> {
        Ok(ProjectKey::parse("core")?)
    }

    /// A file key in the `core` project.
    pub fn key(path: &str) -> Result<automata_index::FileKey, Box<dyn Error>> {
        Ok(automata_index::FileKey::new(Self::core()?, path))
    }
}

/// A workspace whose single project root **is** the workspace root.
///
/// The one shape a `.automata` test needs. With any other root, `.automata/` sits outside
/// every watched root and is dropped by the root match before the handler's own
/// predicate is consulted, which is exactly the blind spot that let a feedback
/// loop pass review.
pub struct RootFixture {
    /// The temporary directory, removed on drop.
    pub dir: TempDir,
    /// The loaded registry.
    pub registry: Registry,
}

impl RootFixture {
    /// Build a workspace rooted at the fixture directory itself.
    ///
    /// Paths are relative to the workspace root, so `src/a.rs` lands in the
    /// project and `.automata/index/graph.db` lands in the derived-state directory.
    pub fn with(files: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        let dir = TempDir::new("root-fixture")?;
        dir.write(&format!("{WORKSPACE_MARKER}/projects.toml"), ROOT_MANIFEST)?;
        for (relative, contents) in files {
            dir.write(relative, contents)?;
        }
        // `.automata/index` exists before the watcher starts, the same way a real
        // workspace has it once the graph is open. A file created inside a
        // directory created in the same instant can be missed by a recursive
        // watch - the platform adds the watch for a new directory a moment after
        // the directory appears - and this test is about the handler's predicate,
        // not about that gap.
        std::fs::create_dir_all(dir.join(WORKSPACE_MARKER).join("index"))?;
        let registry = Registry::load(dir.path())?;
        Ok(Self { dir, registry })
    }

    /// The workspace root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Write a file, relative to the workspace root.
    pub fn write(&self, relative: &str, contents: &str) -> Result<(), Box<dyn Error>> {
        self.dir.write(relative, contents)?;
        Ok(())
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
                        automata_graph::local_key(source.path, name),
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
                        src: automata_graph::local_key(source.path, from),
                        target: to.to_owned(),
                        kind: automata_graph::EdgeKind::Calls,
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

/// An in-memory graph, as the sink.
///
/// A real graph and not a recorder: a test that asserts a prune was *requested*
/// proves nothing about the rows, and the rows are the point. The indexer hands
/// the graph back through [`automata_index::Indexer::sink_mut`] so a test can seed a
/// claim and then query what the prune left.
pub fn sink() -> Result<Graph, Box<dyn Error>> {
    Ok(Graph::open_in_memory()?)
}

/// The symbol keys the graph matches for `query`, through the full-text index.
///
/// The graph has no "symbols in this file" query - that absence is why the
/// indexer keeps its own symbol table - so a test asks by name, which is what a
/// caller would do.
pub fn symbols_matching(graph: &Graph, query: &str) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(graph
        .search_symbols(query, 20)?
        .into_iter()
        .map(|record| record.symbol.key().to_owned())
        .collect())
}

/// The rows of one table of the canonical dump.
///
/// For the two tables the graph has no query for - `occurrences` and
/// `coverage_state` - the dump is the only way to see them, and it renders
/// foreign keys as the identity they point at, so a row can be matched by the
/// symbol key it names rather than by a row id the test would have to discover.
pub fn dump_rows(graph: &Graph, table: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let dump = graph.canonical_dump()?;
    let mut rows = Vec::new();
    let mut inside = false;
    for line in dump.lines() {
        if line == table {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        // A table header is a bare name and a row always carries a field
        // separator, so the first line without one ends the section. An empty
        // table therefore contributes nothing, which is what it should.
        if !line.contains('\u{1f}') {
            inside = false;
            continue;
        }
        rows.push(line.to_owned());
    }
    Ok(rows)
}

/// A note and a claim naming `symbol`, with the claim compiled as `fresh`.
///
/// The indexer does not write the knowledge layer - that is `automata-vault` and
/// `automata-coverage` - so a test that needs a claim to be orphaned has to seed one.
/// Seeding it through the graph's own write path is the point: the prune then
/// meets a row a real caller would have put there.
pub fn seed_claim(
    graph: &mut Graph,
    project: &ProjectKey,
    path: &str,
    symbol: &str,
) -> Result<(), Box<dyn Error>> {
    let note = "notes/design.md";
    let anchor = format!("symbol:{symbol}");
    let mut batch = Snapshot::new();
    batch.note(NoteSpec::new(note, "Design", "the design", "hash-note")?);
    batch.claim(
        ClaimSpec::new(note, ClaimKind::Symbol, symbol, &anchor)?
            .about(SymbolRef::new(project, local_key(path, symbol))?),
    );
    batch.coverage(
        ClaimState::new(note, &anchor, CoverageStatus::Fresh)?
            .computed("h1")
            .locked("h1"),
    );
    graph.write(&batch)?;
    Ok(())
}

/// An edge from one file's symbol to another's, as a re-parse of the source
/// would have produced it.
///
/// The indexer writes edges itself, but only between symbols it knows in one
/// pass; a fixture whose second file was written after the first needs the edge
/// to exist before the deletion can be shown to remove it.
pub fn seed_edge(
    graph: &mut Graph,
    project: &ProjectKey,
    from: (&str, &str),
    to: (&str, &str),
) -> Result<(), Box<dyn Error>> {
    let mut batch = Snapshot::new();
    batch.edge(
        Edge::new(
            SymbolRef::new(project, local_key(from.0, from.1))?,
            SymbolRef::new(project, local_key(to.0, to.1))?,
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        )
        .at(from.0, 1),
    );
    graph.write(&batch)?;
    Ok(())
}
