//! The workflow definition layer: where a workflow's bytes live and which one
//! wins.
//!
//! A workflow is a *definition*, not a setting. The distinction is the item's
//! first rule:
//!
//! | kind | resolution |
//! |---|---|
//! | settings (models, budgets, gates, coverage, keymap) | deep merge, arrays replace, provenance per leaf |
//! | permissions | narrowing only |
//! | definitions (workflows today) | by name, whole, nearest layer wins, hash recorded |
//!
//! Roles and skills do not follow the definitions row yet: they still resolve
//! through their own catalogs (`replen-roles`, `replen-skills`). The rule is written
//! here for the artifact this module owns, and the other two move onto it when
//! their layers land.
//!
//! Structure does not compose: a merged graph is a graph nobody wrote. So this
//! module never merges two documents. It reads `workflows/*.toml` from the
//! global layer (`~/.config/replen/workflows`), the workspace layer
//! (`<root>/<marker>/workflows`) and a project layer
//! (`<root>/<marker>/projects/<name>/workflows`), takes the document's own `name`,
//! and returns the highest layer that declared it, whole, with the origin, the
//! layer and a content hash.
//!
//! The built-in layer holds the board and audit A6.20b ships with the executor:
//! they are compiled in so a trust decision can name the built-in source, and a
//! workspace file of the same name replaces them whole.
//!
//! # What this module parses, and what it deliberately does not
//!
//! It parses enough TOML to answer three layer questions: is the file TOML, does
//! it declare a name, and is that name the file's own stem. The graph itself is
//! parsed and validated by `crate::replen_plan::workflow`, the crate that owns the typed
//! layer; this crate cannot depend on it (layer 1 does not depend on layer 6),
//! and re-implementing the node and edge schema here would be the second
//! vocabulary the seventh layer exists to prevent. A graph typo is refused when
//! the bytes are handed to that parser, and the refusal names the key.
//!
//! # Trust, and what a hash is
//!
//! `hash` is [`crate::replen_config::content_hash`], the change signal the writer already uses
//! to tell whether a document moved. It is not a security boundary: a trust pin
//! needs a cryptographic digest, and the layer that owns `~/.config/replen/trust.toml`
//! will record that pin. This module records the origin, the layer and the
//! change hash a trust check reads; it does not decide whether a workspace or
//! project document is trusted on clone.
//!
//! The test that the resolved bytes are the bytes the typed parser loads
//! (`a_resolved_workflow_source_is_the_document_the_parser_loads`) belongs to
//! A6.20c, the item that adds the trust gate: it needs both crates in one
//! binary, and adding that dependency here would invert the layer order.
//!
//! # One file, one hash, one layer
//!
//! A whole-workflow replacement is a file whose `name` matches the document it
//! replaces. A patch is one file that names its base with `include = "<base>"`
//! and replaces whole nodes: one file, one hash, so "which layer shaped this
//! node" is answerable from the document that won. The graph is applied by
//! `crate::replen_plan::workflow`; this layer only hashes the patch bytes, and it never
//! merges two documents into a fragment per node per layer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_config::document::{line_column, locate_key};
use crate::replen_config::error::{ConfigError, Line, Origin};
use crate::replen_config::resolve::global_config_dir;
use crate::replen_config::trust::{
    Artifact, ArtifactKind, TrustError, TrustGate, TrustRefusal, Verdict,
};
use crate::replen_config::write::content_hash;

/// The directory a layer keeps its workflow documents in.
pub const WORKFLOW_DIRECTORY: &str = "workflows";

// The two `include_str!` paths below name the shipped board and audit
// workflows kept beside `defaults.toml` in this crate's `config/`
// directory: a macro path is resolved by the compiler and cannot read a
// constant, so the files live with the crate that embeds them.

/// The board A6.20b ships with the executor.
pub const BUILTIN_BOARD: &str = include_str!("../config/board.toml");

/// The audit A6.20b ships with the executor.
pub const BUILTIN_AUDIT: &str = include_str!("../config/audit.toml");

/// Which layer a workflow document came from.
///
/// The trust gate (A6.20c) answers per layer: the built-in and global documents
/// are the harness's and the operator's; a workspace or project document is
/// code from a clone and is refused until its hash is pinned. The built-in
/// documents themselves are A6.20b's: the shipped board and audit travel with
/// the executor and its golden test, so this item's built-in layer is empty.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum WorkflowLayer {
    /// The compiled-in board and audit.
    Builtin,
    /// `~/.config/replen/workflows`.
    Global,
    /// `<root>/<marker>/workflows`.
    Workspace,
    /// `<root>/<marker>/projects/<name>/workflows`.
    Project,
}

impl WorkflowLayer {
    /// The word a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "built-in",
            Self::Global => "global",
            Self::Workspace => "workspace",
            Self::Project => "project",
        }
    }
}

impl fmt::Display for WorkflowLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One workflow document, its layer and its content hash.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkflowSource {
    /// The name the document declares, which is also its file's stem.
    pub name: String,
    /// The layer it came from.
    pub layer: WorkflowLayer,
    /// The file it came from, or the built-in origin.
    pub origin: Origin,
    /// [`content_hash`] of the bytes.
    pub hash: String,
    /// The document itself.
    pub text: String,
}

impl WorkflowSource {
    /// Whether this source came from the compiled-in layer.
    #[must_use]
    pub fn is_builtin(&self) -> bool {
        self.layer == WorkflowLayer::Builtin
    }

    /// Whether the document is a patch: it names a base with `include`.
    ///
    /// The check is a shape question, not a graph question: a document that
    /// does not parse is not a patch, and the typed parser refuses it when the
    /// bytes are handed over.
    #[must_use]
    pub fn is_patch(&self) -> bool {
        self.text
            .parse::<Table>()
            .is_ok_and(|table| table.contains_key("include"))
    }

    /// The base a patch names with `include`, when the document is a patch.
    #[must_use]
    pub fn include_name(&self) -> Option<String> {
        let table: Table = self.text.parse().ok()?;
        table
            .get("include")
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
    }
}

/// The three filesystem layers a workflow definition resolves over.
///
/// The built-in documents are lower than all three. The global layer is the
/// operator's, the workspace layer is the repository's, and the project layer is
/// one project's inside it; a name declared in a higher layer replaces the lower
/// one whole.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct WorkflowLayers {
    global: Option<PathBuf>,
    workspace: Option<PathBuf>,
    project: Option<PathBuf>,
}

impl WorkflowLayers {
    /// No filesystem layer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The layers around a workspace root, with the global directory discovered
    /// from `XDG_CONFIG_HOME` or `HOME`.
    ///
    /// The project layer is absent until a caller names the project: a workspace
    /// may host several, and guessing one would resolve another project's graph.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        Self {
            global: global_config_dir().map(|directory| directory.join(WORKFLOW_DIRECTORY)),
            workspace: Some(root.join(WORKSPACE_MARKER).join(WORKFLOW_DIRECTORY)),
            project: None,
        }
    }

    /// The layers for one project inside a workspace.
    ///
    /// `project` is a project name from `<marker>/projects.toml`, not a path; it is
    /// joined as one component under `<marker>/projects`.
    #[must_use]
    pub fn for_project(root: &Path, project: &str) -> Self {
        Self::for_workspace(root).with_project(
            root.join(WORKSPACE_MARKER)
                .join("projects")
                .join(project)
                .join(WORKFLOW_DIRECTORY),
        )
    }

    /// Set the global workflows directory explicitly.
    #[must_use]
    pub fn with_global(mut self, directory: impl Into<PathBuf>) -> Self {
        self.global = Some(directory.into());
        self
    }

    /// Set the workspace workflows directory explicitly.
    #[must_use]
    pub fn with_workspace(mut self, directory: impl Into<PathBuf>) -> Self {
        self.workspace = Some(directory.into());
        self
    }

    /// Set the project workflows directory explicitly.
    #[must_use]
    pub fn with_project(mut self, directory: impl Into<PathBuf>) -> Self {
        self.project = Some(directory.into());
        self
    }

    /// The workspace directory, when one is configured.
    #[must_use]
    pub fn workspace_directory(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    /// The global directory, when one is configured.
    #[must_use]
    pub fn global_directory(&self) -> Option<&Path> {
        self.global.as_deref()
    }

    /// The project directory, when one is configured.
    #[must_use]
    pub fn project_directory(&self) -> Option<&Path> {
        self.project.as_deref()
    }

    /// The effective definitions, by name.
    ///
    /// The built-in layer is empty in A6.20: the shipped documents are A6.20b's
    /// and travel with the executor. A missing directory is not an error,
    /// because a workspace with no workflow layer is simply a workspace with no
    /// workflow. The order is the resolution order: built-in, global,
    /// workspace, project.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] when a layer directory or file cannot be read,
    /// [`ConfigError::Syntax`] when a document is not TOML, and
    /// [`ConfigError::Invalid`] when a document has no readable stem, declares
    /// no string `name`, declares an empty one, or declares one that is not
    /// its file's stem.
    pub fn resolve(&self) -> Result<BTreeMap<String, WorkflowSource>, ConfigError> {
        let mut effective = BTreeMap::new();
        for source in self.sources()? {
            effective.insert(source.name.clone(), source);
        }
        Ok(effective)
    }

    /// One effective definition, by name.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] when a layer directory or file cannot be read,
    /// [`ConfigError::Syntax`] when a document is not TOML, and
    /// [`ConfigError::Invalid`] when a document has no readable stem, declares
    /// no string `name`, declares an empty one, or declares one that is not
    /// its file's stem.
    pub fn source(&self, name: &str) -> Result<Option<WorkflowSource>, ConfigError> {
        Ok(self.resolve()?.remove(name))
    }

    /// Every document that declares `name`, lowest layer first.
    ///
    /// This is the same read [`WorkflowLayers::resolve`] performs, answered for
    /// one name: a patch and the document it extends are two of these, and a
    /// whole replacement makes the lower one unreachable but still a candidate.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] when a layer directory or file cannot be read,
    /// [`ConfigError::Syntax`] when a document is not TOML, and
    /// [`ConfigError::Invalid`] when a document has no readable stem, declares
    /// no string `name`, declares an empty one, or declares one that is not
    /// its file's stem.
    pub fn candidates(&self, name: &str) -> Result<Vec<WorkflowSource>, ConfigError> {
        Ok(self
            .sources()?
            .into_iter()
            .filter(|source| source.name == name)
            .collect())
    }

    /// Every source in the resolution order: built-in, global, workspace,
    /// project.
    fn sources(&self) -> Result<Vec<WorkflowSource>, ConfigError> {
        let mut sources = builtin_sources();
        let layers = [
            (self.global.as_deref(), WorkflowLayer::Global),
            (self.workspace.as_deref(), WorkflowLayer::Workspace),
            (self.project.as_deref(), WorkflowLayer::Project),
        ];
        for (directory, layer) in layers {
            let Some(directory) = directory else {
                continue;
            };
            sources.extend(read_directory(directory, layer)?);
        }
        Ok(sources)
    }

    /// The effective definitions, with every checkout document behind the
    /// trust gate.
    ///
    /// A workspace or project document is **not loaded** until its recorded pin
    /// equals its bytes. It is not loaded and then warned about: the map this
    /// returns does not contain it, and [`GatedWorkflows::refused`] names it
    /// with the risk the request states. Built-in and global documents are the
    /// harness's and the operator's and are not gated.
    ///
    /// # Errors
    ///
    /// [`WorkflowGateError::Config`] when a layer cannot be read, and
    /// [`WorkflowGateError::Trust`] when an artifact's pin cannot be computed.
    pub fn resolve_for_use(&self, gate: &TrustGate) -> Result<GatedWorkflows, WorkflowGateError> {
        let mut definitions = BTreeMap::new();
        let mut refused: BTreeMap<String, Artifact> = BTreeMap::new();
        for (name, source) in &self.resolve()? {
            // A patch is one file, and the graph it produces contains the
            // bytes of every document it includes. Gating the patch alone would
            // let an accepted project patch load an unaccepted workspace base,
            // so every consumed candidate is asked and one refusal refuses the
            // patch whole.
            let mut blocked = false;
            if source.is_patch() {
                let mut visited = BTreeSet::new();
                for consumed in self.consumed_sources(source, &mut visited)? {
                    if let Some(artifact) = consumed.artifact(gate)?
                        && gate.check(&artifact) != Verdict::Accepted
                    {
                        refused.insert(artifact.id().key(), artifact);
                        blocked = true;
                    }
                }
            }
            if blocked {
                continue;
            }
            match source.artifact(gate)? {
                Some(artifact) => match gate.check(&artifact) {
                    Verdict::Accepted => {
                        definitions.insert(name.clone(), source.clone());
                    }
                    _ => {
                        refused.insert(artifact.id().key(), artifact);
                    }
                },
                None => {
                    definitions.insert(name.clone(), source.clone());
                }
            }
        }
        let mut refused: Vec<Artifact> = refused.into_values().collect();
        refused.sort_by_key(|artifact| artifact.id().key());
        Ok(GatedWorkflows {
            definitions,
            refused,
        })
    }

    /// The documents a patch consumes: its base, and the base of a base patch.
    ///
    /// The highest candidate that declares the included name and sits at or
    /// below the patch's layer is the base; a candidate at the same layer is
    /// another file, and the patch itself is excluded by its origin. A patch
    /// whose base is another patch is followed to the whole document at the
    /// bottom, so an unaccepted byte anywhere in the chain refuses the patch.
    fn consumed_sources(
        &self,
        patch: &WorkflowSource,
        visited: &mut BTreeSet<PathBuf>,
    ) -> Result<Vec<WorkflowSource>, WorkflowGateError> {
        let Some(include) = patch.include_name() else {
            return Ok(Vec::new());
        };
        if !visited.insert(
            patch
                .origin
                .path()
                .map_or_else(PathBuf::new, Path::to_path_buf),
        ) {
            return Ok(Vec::new());
        }
        let base = self
            .candidates(&include)?
            .into_iter()
            .rev()
            .find(|candidate| candidate.layer <= patch.layer && candidate.origin != patch.origin);
        let Some(base) = base else {
            return Ok(Vec::new());
        };
        let mut consumed = vec![base.clone()];
        if base.is_patch() {
            consumed.extend(self.consumed_sources(&base, visited)?);
        }
        Ok(consumed)
    }

    /// One effective definition, with the checkout gate applied.
    ///
    /// # Errors
    ///
    /// [`WorkflowGateError::Config`] when a layer cannot be read or parsed, and
    /// [`WorkflowGateError::Trust`] when an artifact's pin cannot be computed.
    pub fn source_for_use(
        &self,
        name: &str,
        gate: &TrustGate,
    ) -> Result<Option<WorkflowSource>, WorkflowGateError> {
        Ok(self.resolve_for_use(gate)?.source(name))
    }
}

/// The definitions that may run, and the checkout artifacts that may not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GatedWorkflows {
    definitions: BTreeMap<String, WorkflowSource>,
    refused: Vec<Artifact>,
}

impl GatedWorkflows {
    /// The definitions whose bytes are accepted, by name.
    #[must_use]
    pub const fn definitions(&self) -> &BTreeMap<String, WorkflowSource> {
        &self.definitions
    }

    /// One accepted definition, by name.
    #[must_use]
    pub fn source(&self, name: &str) -> Option<WorkflowSource> {
        self.definitions.get(name).cloned()
    }

    /// Every refused checkout artifact, in name order.
    #[must_use]
    pub fn refused(&self) -> &[Artifact] {
        &self.refused
    }

    /// The refusals, each with the command that accepts it.
    #[must_use]
    pub fn refusals(&self, gate: &TrustGate) -> Vec<TrustRefusal> {
        self.refused
            .iter()
            .filter_map(|artifact| gate.refuse(artifact).err())
            .collect()
    }
}

/// Why a gated workflow layer could not answer.
#[derive(Debug)]
pub enum WorkflowGateError {
    /// A layer could not be read.
    Config(ConfigError),
    /// A checkout artifact could not be pinned, or is outside the workspace.
    Trust(TrustError),
}

impl fmt::Display for WorkflowGateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => write!(f, "{error}"),
            Self::Trust(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for WorkflowGateError {}

impl From<ConfigError> for WorkflowGateError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

impl From<TrustError> for WorkflowGateError {
    fn from(error: TrustError) -> Self {
        Self::Trust(error)
    }
}

impl WorkflowSource {
    /// The checkout artifact this document is, or `None` when its layer is
    /// trusted.
    ///
    /// The path is made relative to the canonical workspace the gate holds, so
    /// the record and the request spell one path.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when a workspace or project document has no file
    /// origin, its path is outside the workspace, or its name or path is not a
    /// valid artifact identity, and [`TrustError::Read`] when the file cannot
    /// be canonicalized.
    pub fn artifact(&self, gate: &TrustGate) -> Result<Option<Artifact>, TrustError> {
        if !matches!(
            self.layer,
            WorkflowLayer::Workspace | WorkflowLayer::Project
        ) {
            return Ok(None);
        }
        let path = self.origin.path().ok_or_else(|| TrustError::Invalid {
            message: format!(
                "workflow `{}` is a {} layer document with no file origin",
                self.name, self.layer
            ),
        })?;
        Ok(Some(gate.artifact_for_file(
            ArtifactKind::Workflow,
            &self.name,
            path,
            self.text.as_bytes(),
        )?))
    }
}

/// The compiled-in board and audit, in name order.
#[must_use]
pub fn builtin_sources() -> Vec<WorkflowSource> {
    [("audit", BUILTIN_AUDIT), ("board", BUILTIN_BOARD)]
        .into_iter()
        .map(|(name, text)| WorkflowSource {
            name: name.to_owned(),
            layer: WorkflowLayer::Builtin,
            origin: Origin::Builtin,
            hash: content_hash(text.as_bytes()),
            text: text.to_owned(),
        })
        .collect()
}

/// Read every `*.toml` workflow in one layer directory.
///
/// Files are read in name order, so resolution and any refusal are the same on
/// every run. A missing directory is an empty layer; a directory that exists but
/// cannot be read is a refusal, not an empty layer.
///
/// A document's `name` must equal its file's stem, so one directory cannot hold
/// two workflows with one name: the name is what a higher layer replaces and
/// what a trust record pins, and a name that did not identify its file would be
/// a pin nobody could find.
///
/// # Errors
///
/// [`ConfigError::Read`] when the directory or a file cannot be read,
/// [`ConfigError::Syntax`] when a document is not TOML, and
/// [`ConfigError::Invalid`] when a document has no readable stem, declares no
/// string `name`, declares an empty one, or declares one that is not its
/// file's stem.
pub fn read_directory(
    directory: &Path,
    layer: WorkflowLayer,
) -> Result<Vec<WorkflowSource>, ConfigError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ConfigError::Read {
                origin: Origin::file(directory),
                line: Line::unknown(),
                source,
            });
        }
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            origin: Origin::file(directory),
            line: Line::unknown(),
            source,
        })?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            files.push(path);
        }
    }
    files.sort();

    let mut sources = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            origin: Origin::file(path.clone()),
            line: Line::unknown(),
            source,
        })?;
        let name = name_of(&path, &text)?;
        sources.push(WorkflowSource {
            name,
            layer,
            origin: Origin::file(path),
            hash: content_hash(text.as_bytes()),
            text,
        });
    }
    Ok(sources)
}

/// The name a document declares, checked against its file's stem.
fn name_of(path: &Path, text: &str) -> Result<String, ConfigError> {
    let table: Table = text.parse::<Table>().map_err(|error| {
        let (line, column) = error
            .span()
            .map_or((1, 1), |span| line_column(text, span.start));
        ConfigError::Syntax {
            origin: Origin::file(path),
            line,
            column,
            message: error.message().to_owned(),
        }
    })?;

    let origin = Origin::file(path);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| ConfigError::Invalid {
            origin: origin.clone(),
            line: Line::unknown(),
            message: format!(
                "{} has no readable file stem to name its workflow",
                path.display()
            ),
        })?;

    let name = match table.get("name") {
        Some(Value::String(name)) => name.clone(),
        Some(_) => {
            return Err(ConfigError::Invalid {
                origin: origin.clone(),
                line: locate_key(text, "name").map_or_else(Line::unknown, Line::at),
                message: "`name` is not a string; a workflow resolves by name".to_owned(),
            });
        }
        None => {
            return Err(ConfigError::Invalid {
                origin,
                line: Line::unknown(),
                message: format!(
                    "{} declares no `name`; a workflow resolves by name",
                    path.display()
                ),
            });
        }
    };
    if name.is_empty() {
        return Err(ConfigError::Invalid {
            origin,
            line: locate_key(text, "name").map_or_else(Line::unknown, Line::at),
            message: "`name` is empty; a workflow resolves by name".to_owned(),
        });
    }
    if name != stem {
        return Err(ConfigError::Invalid {
            origin,
            line: locate_key(text, "name").map_or_else(Line::unknown, Line::at),
            message: format!(
                "workflow `{name}` sits in `{stem}.toml`; the document's name and its file's stem \
                 are one fact, or trust would pin a name nobody can find"
            ),
        });
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_testkit::TempDir;

    use crate::replen_config::resolve::{Layers, resolve};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A fresh directory for one test, removed when the test ends.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// A minimal workflow document whose graph is not parsed here.
    fn document(name: &str, marker: &str) -> String {
        format!(
            "version = 1\nname = \"{name}\"\nsealed = true\nentry = \"run\"\n\n\
             [nodes.run]\nkind = \"script\"\ncommand = \"{marker}.py\"\n"
        )
    }

    /// Write one workflow file into a layer.
    fn write(directory: &Path, file: &str, text: &str) -> TestResult {
        std::fs::create_dir_all(directory)?;
        std::fs::write(directory.join(file), text)?;
        Ok(())
    }

    #[test]
    fn the_built_in_layer_holds_the_shipped_board_and_audit() -> TestResult {
        let resolved = WorkflowLayers::new().resolve()?;
        assert_eq!(resolved.len(), 2, "the board and the audit");
        for name in ["audit", "board"] {
            let source = resolved
                .get(name)
                .ok_or("the built-in document must resolve")?;
            assert_eq!(source.layer, WorkflowLayer::Builtin);
            assert_eq!(source.origin, Origin::Builtin);
            assert!(source.is_builtin());
            assert_eq!(source.hash, content_hash(source.text.as_bytes()));
        }
        Ok(())
    }

    #[test]
    fn the_workspace_layer_replaces_the_global_one_whole() -> TestResult {
        let root = temp_dir("workflow-layers");
        let global = root.join("global");
        let workspace = root.join("workspace");
        write(&global, "board.toml", &document("board", "global-board"))?;
        write(
            &workspace,
            "board.toml",
            &document("board", "workspace-board"),
        )?;

        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(&workspace);
        let board = layers.source("board")?.ok_or("the board must resolve")?;
        assert_eq!(board.layer, WorkflowLayer::Workspace);
        assert_eq!(board.origin, Origin::file(workspace.join("board.toml")));
        assert!(board.text.contains("workspace-board"));
        assert!(!board.text.contains("global-board"));
        assert_eq!(board.hash, content_hash(board.text.as_bytes()));
        Ok(())
    }

    #[test]
    fn the_project_layer_replaces_the_workspace_layer_whole() -> TestResult {
        let root = temp_dir("workflow-project");
        let workspace = root.join("workspace");
        let project = root.join("project");
        write(&workspace, "board.toml", &document("board", "workspace"))?;
        write(&project, "board.toml", &document("board", "project"))?;

        let layers = WorkflowLayers::new()
            .with_workspace(&workspace)
            .with_project(&project);
        let board = layers.source("board")?.ok_or("the board must resolve")?;
        assert_eq!(board.layer, WorkflowLayer::Project);
        assert_eq!(board.origin, Origin::file(project.join("board.toml")));
        assert!(board.text.contains("project"));
        assert!(!board.text.contains("workspace"));
        Ok(())
    }

    #[test]
    fn for_project_joins_the_project_directory_under_the_workspace() {
        let root = Path::new("/repo");
        let layers = WorkflowLayers::for_project(root, "thing");
        assert_eq!(
            layers.project_directory(),
            Some(
                root.join(WORKSPACE_MARKER)
                    .join("projects/thing/workflows")
                    .as_path()
            )
        );
        assert_eq!(
            layers.workspace_directory(),
            Some(root.join(WORKSPACE_MARKER).join("workflows").as_path())
        );
    }

    #[test]
    fn a_workflow_only_in_the_global_layer_resolves() -> TestResult {
        let root = temp_dir("workflow-global");
        let global = root.join("global");
        write(&global, "review.toml", &document("review", "global-review"))?;
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join("absent"));
        let review = layers.source("review")?.ok_or("review must resolve")?;
        assert_eq!(review.layer, WorkflowLayer::Global);
        assert_eq!(review.origin, Origin::file(global.join("review.toml")));
        let board = layers
            .source("board")?
            .ok_or("the built-in board resolves")?;
        assert_eq!(board.layer, WorkflowLayer::Builtin);
        Ok(())
    }

    #[test]
    fn a_missing_directory_is_an_empty_layer() -> TestResult {
        let root = temp_dir("workflow-missing");
        let layers = WorkflowLayers::new().with_workspace(root.join("absent"));
        let resolved = layers.resolve()?;
        assert_eq!(resolved.len(), 2, "only the built-in board and audit");
        assert!(resolved.values().all(WorkflowSource::is_builtin));
        Ok(())
    }

    #[test]
    fn a_name_that_does_not_match_its_file_is_refused() -> TestResult {
        let root = temp_dir("workflow-name-mismatch");
        write(&root, "board.toml", &document("not-board", "x"))?;
        match read_directory(&root, WorkflowLayer::Workspace) {
            Err(source) => {
                assert!(matches!(source, ConfigError::Invalid { .. }), "{source}");
                let rendered = source.to_string();
                assert!(rendered.contains("not-board"), "{rendered}");
                assert!(rendered.contains("board.toml"), "{rendered}");
            }
            Ok(_) => panic!("a mismatched name must be refused"),
        }
        Ok(())
    }

    #[test]
    fn two_documents_in_one_layer_both_resolve() -> TestResult {
        let root = temp_dir("workflow-two");
        write(&root, "board.toml", &document("board", "one"))?;
        write(&root, "review.toml", &document("review", "two"))?;
        let layers = WorkflowLayers::new().with_workspace(root.path());
        let resolved = layers.resolve()?;
        assert_eq!(
            resolved.len(),
            3,
            "the built-in audit and the workspace board and review"
        );
        assert_eq!(
            resolved.get("board").map(|source| source.layer),
            Some(WorkflowLayer::Workspace)
        );
        assert_eq!(
            resolved.get("review").map(|source| source.layer),
            Some(WorkflowLayer::Workspace)
        );
        Ok(())
    }

    #[test]
    fn a_document_without_a_name_is_refused() -> TestResult {
        let root = temp_dir("workflow-unnamed");
        write(&root, "board.toml", "version = 1\nsealed = true\n")?;
        match read_directory(&root, WorkflowLayer::Workspace) {
            Err(source) => {
                let rendered = source.to_string();
                assert!(rendered.contains("board.toml"), "{rendered}");
                assert!(rendered.contains("name"), "{rendered}");
            }
            Ok(_) => panic!("an unnamed document must be refused"),
        }
        Ok(())
    }

    #[test]
    fn a_patch_is_one_file_and_its_hash_covers_the_patched_document() -> TestResult {
        let root = temp_dir("workflow-patch");
        let workspace = root.join("workspace");
        let patch = "version = 1\nname = \"board\"\nsealed = true\nentry = \"run\"\n\
                     include = \"board\"\n\n[nodes.run]\nkind = \"script\"\n\
                     command = \"dispatch.py status\"\n";
        write(&workspace, "board.toml", patch)?;
        let layers = WorkflowLayers::new().with_workspace(&workspace);
        let source = layers.source("board")?.ok_or("the patch must resolve")?;
        assert_eq!(source.name, "board");
        assert_eq!(source.layer, WorkflowLayer::Workspace);
        assert_eq!(source.hash, content_hash(patch.as_bytes()));

        // The node is patched inside this one file; a second version of the
        // same file is a new hash, not a second fragment with its own layer.
        let edited = patch.replace("dispatch.py status", "dispatch.py validate");
        write(&workspace, "board.toml", &edited)?;
        let changed = layers
            .source("board")?
            .ok_or("the edited patch must resolve")?;
        assert_ne!(changed.hash, source.hash);
        assert_eq!(changed.layer, WorkflowLayer::Workspace);
        Ok(())
    }

    #[test]
    fn a_document_that_is_not_toml_names_the_file_and_line() -> TestResult {
        let root = temp_dir("workflow-syntax");
        write(&root, "board.toml", "[nodes\nkind = \"script\"\n")?;
        match read_directory(&root, WorkflowLayer::Workspace) {
            Err(source) => {
                assert!(matches!(source, ConfigError::Syntax { .. }), "{source}");
                let rendered = source.to_string();
                assert!(rendered.contains("board.toml"), "{rendered}");
            }
            Ok(_) => panic!("invalid TOML must be refused"),
        }
        Ok(())
    }

    #[test]
    fn a_workspace_workflow_is_not_loaded_until_accepted() -> TestResult {
        let root = temp_dir("workflow-gate");
        let store = temp_dir("workflow-gate-store");
        let workspace = root.join("workspace");
        write(
            &workspace,
            "board.toml",
            &document("board", "workspace-board"),
        )?;
        let layers = WorkflowLayers::new()
            .with_workspace(&workspace)
            .with_global(root.path().join("absent"));
        let trust_path = store.path().join("trust.toml");
        let gate = TrustGate::new(root.path(), &trust_path)?;

        let gated = layers.resolve_for_use(&gate)?;
        assert!(
            gated.source("board").is_none(),
            "the checkout board is not loaded before acceptance"
        );
        assert_eq!(gated.refused().len(), 1);
        let artifact = gated.refused().first().ok_or("refused artifact")?;
        assert_eq!(artifact.id().key(), "workflow:board@workspace/board.toml");
        assert_eq!(artifact.path(), "workspace/board.toml");
        assert!(
            artifact.risk().contains("1 command"),
            "the risk is on the artifact: {}",
            artifact.risk()
        );

        let mut gate = gate;
        gate.accept(artifact, "2026-11-24T00:00:00Z")?;
        let gated = layers.resolve_for_use(&gate)?;
        let loaded = gated.source("board").ok_or("the accepted board loads")?;
        assert_eq!(loaded.layer, WorkflowLayer::Workspace);
        assert_eq!(gated.refused(), []);
        Ok(())
    }

    #[test]
    fn an_edited_workflow_re_asks_for_that_document_only() -> TestResult {
        let root = temp_dir("workflow-gate-edit");
        let store = temp_dir("workflow-gate-edit-store");
        let workspace = root.join("workspace");
        write(&workspace, "board.toml", &document("board", "one"))?;
        write(&workspace, "review.toml", &document("review", "two"))?;
        let layers = WorkflowLayers::new().with_workspace(&workspace);
        let trust_path = store.path().join("trust.toml");
        let mut gate = TrustGate::new(root.path(), &trust_path)?;

        for artifact in layers.resolve_for_use(&gate)?.refused() {
            gate.accept(artifact, "t1")?;
        }
        assert_eq!(layers.resolve_for_use(&gate)?.refused().len(), 0);

        write(&workspace, "board.toml", &document("board", "edited"))?;
        let gated = layers.resolve_for_use(&gate)?;
        assert_eq!(
            gated
                .refused()
                .iter()
                .map(|artifact| artifact.id().key())
                .collect::<Vec<_>>(),
            vec!["workflow:board@workspace/board.toml".to_owned()],
            "the edit re-asks that document only"
        );
        assert!(
            gated.source("review").is_some(),
            "the other document still loads"
        );
        Ok(())
    }

    #[test]
    fn the_global_layer_is_never_gated() -> TestResult {
        let root = temp_dir("workflow-gate-global");
        let store = temp_dir("workflow-gate-global-store");
        let global = root.join("global");
        write(&global, "review.toml", &document("review", "operator"))?;
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.path().join("absent"));
        let gate = TrustGate::new(root.path(), &store.path().join("trust.toml"))?;
        let gated = layers.resolve_for_use(&gate)?;
        let review = gated
            .source("review")
            .ok_or("the operator's review loads")?;
        assert_eq!(review.layer, WorkflowLayer::Global);
        assert_eq!(gated.refused(), []);
        Ok(())
    }

    #[test]
    fn the_settings_layer_still_reads_beside_a_refused_workflow() -> TestResult {
        let root = temp_dir("workflow-gate-data");
        let store = temp_dir("workflow-gate-data-store");
        std::fs::create_dir_all(root.path().join(WORKSPACE_MARKER).join("workflows"))?;
        std::fs::create_dir_all(root.path().join(WORKSPACE_MARKER))?;
        write(
            &root.path().join(WORKSPACE_MARKER).join("workflows"),
            "board.toml",
            &document("board", "workspace"),
        )?;
        write(
            &root.path().join(WORKSPACE_MARKER),
            "git.toml",
            "[git]\nhistory = \"merge\"\n",
        )?;
        let layers = WorkflowLayers::for_workspace(root.path());
        let gate = TrustGate::new(root.path(), &store.path().join("trust.toml"))?;
        assert!(layers.resolve_for_use(&gate)?.source("board").is_none());

        // The data layer is not consulted by the trust gate at all: the same
        // workspace resolves its setting while its workflow is refused.
        let resolved = resolve(&Layers::discover(root.path(), None))?;
        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "merge");
        Ok(())
    }

    #[test]
    fn candidates_names_every_layer_lowest_first() -> TestResult {
        let root = temp_dir("workflow-candidates");
        let global = root.join("global");
        let workspace = root.join("workspace");
        write(&global, "board.toml", &document("board", "global"))?;
        write(&workspace, "board.toml", &document("board", "workspace"))?;
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(&workspace);
        let candidates = layers.candidates("board")?;
        let layers: Vec<WorkflowLayer> = candidates.iter().map(|source| source.layer).collect();
        assert_eq!(
            layers,
            vec![
                WorkflowLayer::Builtin,
                WorkflowLayer::Global,
                WorkflowLayer::Workspace,
            ]
        );
        assert!(candidates[1].text.contains("global"));
        assert!(candidates[2].text.contains("workspace"));
        Ok(())
    }

    #[test]
    fn an_accepted_patch_over_an_unaccepted_base_is_refused() -> TestResult {
        let root = temp_dir("workflow-patch-base");
        let store = temp_dir("workflow-patch-base-store");
        let workspace = root.path().join(WORKSPACE_MARKER).join("workflows");
        let project = root
            .path()
            .join(WORKSPACE_MARKER)
            .join("projects/demo/workflows");
        write(&workspace, "board.toml", &document("board", "workspace"))?;
        write(
            &project,
            "board.toml",
            "version = 1\nname = \"board\"\nsealed = true\nentry = \"run\"\n\
             include = \"board\"\n\
             [nodes.run]\nkind = \"script\"\ncommand = \"dispatch.py status\"\n\
             on_enter = [{ command = \"dispatch.py status\", output = \"status\" }]\n",
        )?;
        let layers = WorkflowLayers::new()
            .with_workspace(&workspace)
            .with_project(&project);
        let trust_path = store.path().join("trust.toml");
        let mut gate = TrustGate::new(root.path(), &trust_path)?;

        // Both documents are checkout artifacts with the same name and
        // different paths, and the project patch is the effective definition.
        let patch = layers
            .candidates("board")?
            .into_iter()
            .find(|source| source.layer == WorkflowLayer::Project)
            .ok_or("the project patch")?
            .artifact(&gate)?
            .ok_or("the patch is a checkout artifact")?;
        gate.accept(&patch, "t1")?;

        // The patch's own bytes are accepted, but the base it includes is not,
        // so the patch is not loaded and the base is named.
        let gated = layers.resolve_for_use(&gate)?;
        eprintln!(
            "accepted patch, unaccepted base: loaded={:?} refused={:?}",
            gated.definitions().keys().collect::<Vec<_>>(),
            gated
                .refused()
                .iter()
                .map(|artifact| artifact.id().key())
                .collect::<Vec<_>>()
        );
        assert!(
            gated.source("board").is_none(),
            "an accepted patch must not load an unaccepted base"
        );
        assert_eq!(
            gated
                .refused()
                .iter()
                .map(|artifact| artifact.id().key())
                .collect::<Vec<_>>(),
            vec![format!(
                "workflow:board@{WORKSPACE_MARKER}/workflows/board.toml"
            )],
            "the refusal names the base the patch consumes"
        );

        let base = layers
            .candidates("board")?
            .into_iter()
            .find(|source| source.layer == WorkflowLayer::Workspace)
            .ok_or("the workspace base")?
            .artifact(&gate)?
            .ok_or("the base is a checkout artifact")?;
        gate.accept(&base, "t2")?;
        let gated = layers.resolve_for_use(&gate)?;
        let loaded = gated.source("board").ok_or("the accepted chain loads")?;
        assert_eq!(loaded.layer, WorkflowLayer::Project);
        assert_eq!(gated.refused(), []);
        Ok(())
    }
}
