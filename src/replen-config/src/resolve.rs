//! Resolving the layers into one effective configuration.
//!
//! Five layers, lowest first, later wins:
//!
//! | # | Layer | Where |
//! |---|---|---|
//! | 1 | built-in | `config/defaults.toml`, compiled in |
//! | 2 | global | `~/.replen` (`REPLEN_HOME` overrides when absolute) |
//! | 3 | ancestors | every ancestor's `<dir>/.replen`, filesystem root down to parent |
//! | 4 | workspace | `<root>/<marker>` |
//! | 5 | project | `<root>/<marker>/projects/<name>` |
//! | 6 | session | `--set key=value`, on the command line |
//!
//! A layer is a directory of `.toml` files, read in file-name order, each one
//! a partial [`Config`]: the tables it names, and nothing else. A missing
//! directory is not an error, because a workspace with no configuration is a
//! workspace running on the defaults.
//!
//! The merge is a deep merge of TOML tables, so a layer that sets
//! `[git] history` keeps every other `git` value from below it. Arrays
//! replace rather than concatenate: a list that could grow silently across
//! layers would make `explain` lie about where a rule came from.
//!
//! Provenance is recorded per leaf path as the layers are read, so every
//! effective value can name the layer that set it, and `explain` can list the
//! values it overrode.
//!
//! # One owner per file
//!
//! The workspace layer is `<root>/<marker>`, and it holds files this crate does not
//! own. [`FOREIGN`] names them, and they are skipped rather than parsed. Today
//! that is four files: `<marker>/projects.toml` (the project registry,
//! `replen-workspace`), `<marker>/labels.toml` (the label registry, `replen-labels`),
//! `<marker>/addons.toml` (the addon registry, `replen-addons`) and
//! `<marker>/coverage.toml` (the coverage policy, `replen-coverage`).
//!
//! Skipping a whole file is not the same relaxation as tolerating an unknown
//! key, and the difference is the reason this shape was chosen over teaching
//! this schema the project table:
//!
//! - **`deny_unknown_fields` stays absolute for every file that is read.** A
//!   mistyped setting is still a refusal, because a typo cannot rename the
//!   file. Teaching the schema a pass-through project table would instead mean
//!   this crate validates a table it does not understand, which is the same
//!   "enumerate another crate's vocabulary" mistake that made
//!   [`crate::replen_config::Backend`] a shape-validated string.
//! - **The registry is not layer-merged.** Arrays replace across layers here,
//!   deliberately, so a `[[project]]` array read through this resolver would be
//!   replaced wholesale by any higher layer that mentioned it - a project
//!   disappearing silently, which is exactly what the registry exists to
//!   prevent. A file this crate never reads cannot be merged away.
//! - **One file, one reader, one meaning.** Read by both crates, `<marker>`'s
//!   manifest would have two readers with two notions of its content: this
//!   one's merged view and `replen-workspace`'s raw one. They would disagree the
//!   first time a project layer set anything.
//!
//! The list is by exact file name, so a file merely named *like* the registry
//! (`<marker>/project.toml`, a typo) is still read as settings and still refused for
//! its unknown keys. Nothing here becomes silent.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::replen_core::{SCHEMA, WORKSPACE_MARKER};

use crate::replen_config::document::{Document, known_paths};
use crate::replen_config::error::{ConfigError, Origin, Suggestions};
use crate::replen_config::schema::{Config, Effective, EffectiveManaged, Permissions};

/// The built-in defaults, compiled in.
pub const DEFAULTS_TOML: &str = include_str!("../config/defaults.toml");

/// File names in the workspace layer that another crate owns, and that this
/// crate must not read.
///
/// Each entry is a file with one reader, and that reader is not this crate:
///
/// - `projects.toml` - the project registry, read by `replen-workspace`.
/// - `labels.toml` - the label registry, read by `replen-labels` (K3.11).
/// - `addons.toml` - the addon registry, read by `replen-addons` (X7.1).
/// - `coverage.toml` - the coverage policy, read by `replen-coverage` (V4.8a).
///
/// This crate must not parse any of them, for the three reasons the module
/// documentation gives - `deny_unknown_fields` stays absolute, a registry is
/// never layer-merged, and one file keeps one reader.
///
/// The list is not maintained by memory alone. `scripts/scaffold.py`'s
/// `WORKSPACE_FILES` table records which crate owns each `<marker>/*.toml`, and
/// `scripts/gates/ownership.py` fails the offline gate when the two disagree.
/// It exists because this list was hand-maintained and both K3.11 and X7.1
/// arrived at the same wall: their own file was parsed as settings and refused
/// for keys that were correct in its own schema, with nothing in the failure to
/// say that the fix was one line here.
///
/// The match is on the exact file name and only in the workspace layer, so a
/// near miss is still read as settings. The global layer has its own list,
/// [`GLOBAL_FOREIGN`]: the file that belongs elsewhere there is the user's
/// credentials store, not a workspace registry.
pub const FOREIGN: &[&str] = &[
    "addons.toml",
    "coverage.toml",
    "environments.toml",
    "labels.toml",
    "projects.toml",
    "repl-mcp.toml",
];

/// File names in the global layer that another crate owns.
///
/// `credentials.toml` belongs to `replen-secrets`: its whole purpose is a value
/// that must not be printed, diffed or synced, and it is not a setting
/// (ADR-0012 decision 4). `trust.toml` belongs to the trust record
/// ([`crate::replen_config::trust`]): it is keyed by workspace paths and its `[workspace]`
/// table is not a setting. Reading either here would break every `config
/// explain` on a machine that has one - the keys are unknown - and would teach
/// this crate another file's shape. Each keeps exactly one reader.
///
/// It is a separate list from [`FOREIGN`] because that one is tied to the
/// workspace layer by the ownership gate: a name there must be a `<marker>/*.toml`
/// with an owner in the census, and these files are never in a workspace.
pub const GLOBAL_FOREIGN: &[&str] = &["credentials.toml", "trust.toml"];

/// One directory a layer reads, and the names in it that belong elsewhere.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// The directory.
    pub directory: &'a Path,
    /// File names in it that another crate owns. They are skipped, not parsed.
    pub foreign: &'static [&'static str],
}

impl Source<'_> {
    /// Whether a file is one this crate must leave alone.
    ///
    /// The global-only foreign files (`credentials.toml`, `trust.toml`) are
    /// skipped in every layer: an ancestor `.replen` at the user's home is
    /// the same directory as the global layer, and a checkout copy is never a
    /// setting either. The workspace-owned registries are skipped in every
    /// layer for the same reason: the home directory can itself be a
    /// workspace, and then `~/.replen` is both the global layer and the
    /// workspace layer, so a seeded `projects.toml` there belongs to
    /// `replen-workspace` and must not be parsed as settings.
    fn is_foreign(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                self.foreign.contains(&name)
                    || GLOBAL_FOREIGN.contains(&name)
                    || FOREIGN.contains(&name)
            })
    }
}

/// The built-in defaults as text.
#[must_use]
pub const fn defaults_text() -> &'static str {
    DEFAULTS_TOML
}

/// The built-in defaults parsed into a table.
///
/// # Errors
///
/// [`ConfigError::Syntax`] when the compiled-in defaults are not TOML. That is
/// a defect in this build, never a file an operator wrote.
pub fn defaults_table() -> Result<Table, ConfigError> {
    DEFAULTS_TOML
        .parse::<Table>()
        .map_err(|error| ConfigError::Syntax {
            origin: Origin::Builtin,
            line: 1,
            column: 1,
            message: error.message().to_owned(),
        })
}

/// The built-in defaults as the schema type.
///
/// This is the only place a default value comes from. A field with no entry in
/// the defaults file fails here, which is how the schema and the data are kept
/// in step.
///
/// # Errors
///
/// [`ConfigError::Syntax`] when the compiled-in defaults are not TOML, and
/// [`ConfigError::Invalid`] when they do not fit the schema. Both are defects
/// in this build, never a file an operator wrote.
pub fn defaults() -> Result<Config, ConfigError> {
    let table = defaults_table()?;
    Value::Table(table)
        .try_into::<Config>()
        .map_err(|error| ConfigError::Invalid {
            origin: Origin::Builtin,
            line: crate::replen_config::error::Line::unknown(),
            message: error.message().to_owned(),
        })
}

/// One layer's contribution to a key, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// The layer that set it.
    pub layer: Origin,
    /// The value, rendered for display.
    pub value: String,
}

/// What `explain` answers: the effective value, the layer that set it, and
/// what it overrode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    /// The key that was asked about.
    pub key: String,
    /// The effective value, rendered.
    pub value: String,
    /// The layer that set the effective value.
    pub layer: Origin,
    /// Lower-precedence values for the same key, lowest first.
    pub alternatives: Vec<Setting>,
}

impl Explanation {
    /// The single line the CLI prints.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!("{} = {}  [{}]", self.key, self.value, self.layer);
        if self.alternatives.is_empty() {
            out.push_str("\n  no other layer sets it");
            return out;
        }
        for alternative in &self.alternatives {
            out.push_str("\n  overrode ");
            out.push_str(&alternative.value);
            out.push_str("  [");
            out.push_str(&alternative.layer.to_string());
            out.push(']');
        }
        out
    }
}

/// Where the layers live, and what the command line adds.
#[derive(Debug, Clone, Default)]
pub struct Layers {
    legacy_global: Option<PathBuf>,
    global: Option<PathBuf>,
    ancestors: Vec<PathBuf>,
    workspace: Option<PathBuf>,
    project: Option<PathBuf>,
    flags: Vec<(String, String)>,
    managed: Option<PathBuf>,
    managed_default: bool,
}

impl Layers {
    /// No layer but the built-in defaults.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Discover the layers around a workspace root.
    ///
    /// The global layer is `~/.replen`. Every ancestor directory's
    /// `<dir>/.replen` up to the filesystem root is included from farthest
    /// to nearest, so a parent workspace config applies to nested repos. The
    /// workspace layer is `<root>/<marker>`; the project layer is
    /// `<root>/<marker>/projects/<name>` when a project is named.
    #[must_use]
    pub fn discover(root: &Path, project: Option<&str>) -> Self {
        let mut ancestors = Vec::new();
        let mut ancestor = root.parent();
        while let Some(directory) = ancestor {
            ancestors.push(directory.join(WORKSPACE_MARKER));
            ancestor = directory.parent();
        }
        ancestors.reverse();
        Self {
            legacy_global: legacy_global_config_dir(),
            global: global_config_dir(),
            ancestors,
            workspace: Some(root.join(WORKSPACE_MARKER)),
            project: project.map(|name| root.join(WORKSPACE_MARKER).join("projects").join(name)),
            flags: Vec::new(),
            managed: managed_config_dir(),
            managed_default: true,
        }
    }

    /// Set the global layer explicitly.
    #[must_use]
    pub fn with_global(mut self, dir: impl Into<PathBuf>) -> Self {
        self.global = Some(dir.into());
        self
    }

    /// Set the legacy global layer explicitly.
    #[must_use]
    pub fn with_legacy_global(mut self, dir: impl Into<PathBuf>) -> Self {
        self.legacy_global = Some(dir.into());
        self
    }

    /// The legacy global layer directory, when one is configured.
    #[must_use]
    pub fn legacy_global_dir(&self) -> Option<&Path> {
        self.legacy_global.as_deref()
    }

    /// Set the ancestor layers explicitly, in precedence order (farthest first).
    #[must_use]
    pub fn with_ancestors(mut self, dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        self.ancestors = dirs.into_iter().collect();
        self
    }

    /// The ancestor layer directories, in precedence order.
    #[must_use]
    pub fn ancestors(&self) -> &[PathBuf] {
        &self.ancestors
    }

    /// Set the workspace layer explicitly.
    #[must_use]
    pub fn with_workspace(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace = Some(dir.into());
        self
    }

    /// Set the project layer explicitly.
    #[must_use]
    pub fn with_project(mut self, dir: impl Into<PathBuf>) -> Self {
        self.project = Some(dir.into());
        self
    }

    /// The global layer directory, when one is configured.
    #[must_use]
    pub fn global_dir(&self) -> Option<&Path> {
        self.global.as_deref()
    }

    /// The workspace layer directory, when one is configured.
    ///
    /// This is what a [`crate::replen_config::Writer`] for the workspace layer writes: the
    /// directory itself, never a directory below it.
    #[must_use]
    pub fn workspace_dir(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    /// The project layer directory, when a project was named.
    #[must_use]
    pub fn project_dir(&self) -> Option<&Path> {
        self.project.as_deref()
    }

    /// Set the managed policy directory explicitly (embedding and tests).
    ///
    /// The default production location is selected by the OS and is never
    /// overridable from a repository or an environment variable. This builder
    /// is for a host that ships its own embedding or a test fixture.
    #[must_use]
    pub fn with_managed(mut self, dir: impl Into<PathBuf>) -> Self {
        self.managed = Some(dir.into());
        self.managed_default = false;
        self
    }

    /// The managed policy directory, when one is configured.
    #[must_use]
    pub fn managed_dir(&self) -> Option<&Path> {
        self.managed.as_deref()
    }

    /// Add a session flag, as `key=value`.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.flags.push((key.into(), value.into()));
    }

    /// The directories and their foreign files, in precedence order, skipping
    /// the layers that are unset.
    ///
    /// The workspace layer's foreign files are named by [`FOREIGN`], and the
    /// global layer's by [`GLOBAL_FOREIGN`]; the resolver skips both anyway.
    #[must_use]
    pub fn sources(&self) -> Vec<Source<'_>> {
        let mut sources = Vec::with_capacity(3 + self.ancestors.len());
        if let Some(directory) = self.legacy_global.as_deref()
            && self.global.as_deref() != Some(directory)
        {
            sources.push(Source {
                directory,
                foreign: GLOBAL_FOREIGN,
            });
        }
        if let Some(directory) = self.global.as_deref() {
            sources.push(Source {
                directory,
                foreign: GLOBAL_FOREIGN,
            });
        }
        for directory in &self.ancestors {
            sources.push(Source {
                directory: directory.as_path(),
                foreign: FOREIGN,
            });
        }
        if let Some(directory) = self.workspace.as_deref() {
            sources.push(Source {
                directory,
                foreign: FOREIGN,
            });
        }
        if let Some(directory) = self.project.as_deref() {
            sources.push(Source {
                directory,
                foreign: &[],
            });
        }
        sources
    }
}

/// The global configuration directory, from the process environment.
///
/// Canonical root is `~/.replen`. `REPLEN_HOME` overrides it when it is
/// an absolute path; this is how hermetic tests and custom installs isolate
/// the global layer. The decision itself is [`global_config_dir_in`].
#[must_use]
pub fn global_config_dir() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("REPLEN_HOME") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
    }
    let home = std::env::var_os("HOME");
    global_config_dir_in(None, home.as_deref())
}

/// The canonical global configuration directory, given the environment home.
///
/// `$HOME/.replen`. The legacy `$XDG_CONFIG_HOME/replen` location is not
/// canonical; the `_xdg` parameter is kept for API stability and ignored.
/// Neither home nor xdg being set is not an error: the layer is absent.
#[must_use]
pub fn global_config_dir_in(
    _xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let home = home?;
    Some(PathBuf::from(home).join(WORKSPACE_MARKER))
}

/// The legacy global configuration directory from the process environment.
///
/// `$XDG_CONFIG_HOME/replen`, or `$HOME/.config/replen` when XDG is unset
/// or relative. `REPLEN_HOME` suppresses it so hermetic tests never read the
/// host's legacy directory. The directory is returned only when it exists and
/// carries configuration files; it is read below the canonical global layer
/// with a deprecation warning and moved by `replen config migrate
/// --legacy-global`.
#[must_use]
pub fn legacy_global_config_dir() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("REPLEN_HOME") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return None;
        }
    }
    let home = std::env::var_os("HOME");
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let candidate = legacy_global_config_dir_in(xdg.as_deref(), home.as_deref())?;
    let canonical = global_config_dir_in(None, home.as_deref());
    if canonical.as_deref() == Some(candidate.as_path()) {
        return None;
    }
    crate::replen_config::bootstrap::has_config_files(&candidate).then_some(candidate)
}

/// Pure legacy global path calculation, for tests.
#[must_use]
pub fn legacy_global_config_dir_in(
    xdg_config: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(value) = xdg_config {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path.join("replen"));
        }
    }
    home.map(|home| PathBuf::from(home).join(".config").join("replen"))
}

/// The organization-managed policy directory for this OS, when one exists.
///
/// The path is fixed by the operating system rather than by an environment
/// variable so a repository or shell profile cannot redirect or disable the
/// managed policy. Linux uses `/etc/replen/managed`; macOS uses the
/// system Library directory; Windows uses the program data directory.
#[must_use]
pub fn managed_config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        return std::env::var_os("ProgramData")
            .map(|root| PathBuf::from(root).join("Replen").join("managed"));
    }
    if cfg!(target_os = "macos") {
        return Some(PathBuf::from("/Library/Application Support/Replen/managed"));
    }
    if cfg!(target_os = "linux") {
        return Some(PathBuf::from("/etc/replen/managed"));
    }
    None
}

/// One layer's typed `[permissions]` table, and where the layer lives.
///
/// The effective `config().permissions` is what `config.explain` displays: the
/// highest layer's value, because arrays replace across layers like every other
/// config value. It is not what the broker consumes. A permission is a meet, so
/// the broker needs every layer's own table; a narrower layer that replaced a
/// wider one would widen the effective permission, which `ADR-0003` rule 1 and
/// `docs/permissions.md` rule 5 forbid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionLayer {
    /// The origin of the layer: the file that carried the table, or the session
    /// flag.
    pub origin: Origin,
    /// The typed table the layer wrote. `None` on a field means the layer did
    /// not set that key; an empty list means it set the key to no entries.
    pub permissions: Permissions,
}

/// One child directory's `<marker>/permissions.toml` table.
///
/// The directory is workspace-relative and uses `/` separators. Child files
/// are permissions-only: they cannot change other configuration and their rules
/// apply only under this directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPermissionLayer {
    /// The child directory, workspace-relative.
    pub directory: String,
    /// The file the table came from.
    pub origin: Origin,
    /// The typed table the file wrote.
    pub permissions: Permissions,
}

/// Discover child-directory permission files under a workspace root.
///
/// Every non-hidden child directory may carry `<marker>/permissions.toml`;
/// the workspace root itself is the workspace layer and is not repeated here.
/// The walk skips symlinks and the `.git`, `.replen`, `target` and
/// `node_modules` directories so internal and build trees cannot inject rules.
///
/// # Errors
///
/// Returns the config error naming the child file when one is unreadable,
/// malformed, names another key, or cannot fit the `[permissions]` table.
pub fn child_permission_layers(root: &Path) -> Result<Vec<ChildPermissionLayer>, ConfigError> {
    let known = known_paths(&defaults_table()?);
    let mut layers = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(ConfigError::Read {
                    origin: Origin::file(&directory),
                    line: crate::replen_config::error::Line::unknown(),
                    source,
                });
            }
        };
        for entry in entries {
            let entry = entry.map_err(|source| ConfigError::Read {
                origin: Origin::file(&directory),
                line: crate::replen_config::error::Line::unknown(),
                source,
            })?;
            let file_type = entry.file_type().map_err(|source| ConfigError::Read {
                origin: Origin::file(entry.path()),
                line: crate::replen_config::error::Line::unknown(),
                source,
            })?;
            if !file_type.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.as_ref() == WORKSPACE_MARKER
                || name.starts_with('.')
                || matches!(name.as_ref(), "target" | "node_modules")
            {
                continue;
            }
            let child = entry.path();
            // A nested directory that carries its own settings or project
            // registry is a separate workspace, not a child permissions
            // layer. Its own permissions file is that workspace's workspace
            // layer (full actions allowed), so walking into it here would
            // reject a valid workspace as an invalid child entry.
            let marker = child.join(WORKSPACE_MARKER);
            if marker.join("config.toml").is_file() || marker.join("projects.toml").is_file() {
                continue;
            }
            let candidate = marker.join("permissions.toml");
            if candidate.is_file() {
                let origin = Origin::file(&candidate);
                let text =
                    std::fs::read_to_string(&candidate).map_err(|source| ConfigError::Read {
                        origin: origin.clone(),
                        line: crate::replen_config::error::Line::unknown(),
                        source,
                    })?;
                let document = Document::parse(origin.clone(), &text, &known)?;
                check_version(&document, &origin)?;
                for key in document.table.keys() {
                    if key != "permissions" && key != "version" && key != "schema_version" {
                        return Err(ConfigError::Invalid {
                            origin,
                            line: crate::replen_config::error::Line::unknown(),
                            message: format!(
                                "a child permissions file may only carry [permissions], found `{key}`"
                            ),
                        });
                    }
                }
                if let Some(permissions) = permissions_of(&origin, &document.table)? {
                    let relative = child.strip_prefix(root).unwrap_or(&child);
                    layers.push(ChildPermissionLayer {
                        directory: relative.to_string_lossy().replace('\\', "/"),
                        origin,
                        permissions,
                    });
                }
            }
            stack.push(child);
        }
    }
    layers.sort_by(|left, right| left.directory.cmp(&right.directory));
    Ok(layers)
}

/// The effective configuration and the record of where each value came from.
#[derive(Debug, Clone)]
pub struct Resolved {
    config: Effective,
    settings: BTreeMap<String, Vec<Setting>>,
    consulted: Vec<Origin>,
    permission_layers: Vec<PermissionLayer>,
    managed_source: Option<PathBuf>,
    warnings: Vec<String>,
}

impl Resolved {
    /// The effective configuration: every table present.
    #[must_use]
    pub const fn config(&self) -> &Effective {
        &self.config
    }

    /// Every layer's typed `[permissions]` table, lowest precedence first.
    ///
    /// The built-in layer is included; its `mode` is the value a write would
    /// set, not a rule, and the consumer skips it. A layer that wrote an empty
    /// list is present with an empty list, which is a different fact from a
    /// layer that did not write the key at all.
    #[must_use]
    pub fn permission_layers(&self) -> &[PermissionLayer] {
        &self.permission_layers
    }

    /// The layers that contributed a document, in precedence order.
    #[must_use]
    pub fn consulted(&self) -> &[Origin] {
        &self.consulted
    }

    /// The managed policy source path, when one is configured.
    #[must_use]
    pub fn managed_source(&self) -> Option<&Path> {
        self.managed_source.as_deref()
    }

    /// Non-fatal resolution warnings, such as a legacy global directory read
    /// below the canonical layer.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Every leaf key the configuration has, with its effective setting.
    #[must_use]
    pub const fn settings(&self) -> &BTreeMap<String, Vec<Setting>> {
        &self.settings
    }

    /// Explain one key: its value, the layer that set it, and what it overrode.
    ///
    /// A key with children in the schema (a table such as `git`, or an open map
    /// such as `tools.backends`) explains as the merged subtree, because that
    /// is the effective value: the empty table a layer wrote is not.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownKeyRequest`] when no setting and no descendant
    /// setting carries `key`; the refusal also carries the nearest known keys.
    pub fn explain(&self, key: &str) -> Result<Explanation, ConfigError> {
        let prefix = format!("{key}.");
        let descendants: Vec<(&String, &Vec<Setting>)> = self
            .settings
            .range(prefix.clone()..)
            .take_while(|(path, _)| path.starts_with(&prefix))
            .collect();
        if !descendants.is_empty() {
            return Ok(subtree(key, &prefix, &descendants, &self.consulted));
        }

        if let Some((effective, overridden)) = self
            .settings
            .get(key)
            .and_then(|settings| settings.split_last())
        {
            return Ok(Explanation {
                key: key.to_owned(),
                value: effective.value.clone(),
                layer: effective.layer.clone(),
                alternatives: overridden.to_vec(),
            });
        }

        Err(ConfigError::UnknownKeyRequest {
            key: key.to_owned(),
            suggestions: Suggestions::new(self.suggest(key)),
        })
    }

    /// The nearest known keys to a key that does not exist.
    fn suggest(&self, key: &str) -> Vec<String> {
        let mut scored: Vec<(usize, String)> = self
            .settings
            .keys()
            .map(|candidate| (edit_distance(key, candidate), candidate.clone()))
            .filter(|(distance, _)| *distance <= 4)
            .collect();
        scored.sort();
        scored.into_iter().take(3).map(|(_, key)| key).collect()
    }
}

/// Resolve the managed policy effective for one workspace root.
///
/// Used by hosts that read their own files outside the layered config resolver
/// (for example the REPL-MCP loader) so the same managed allowlist applies.
///
/// # Errors
///
/// Returns the same configuration refusal the resolver produces for an invalid
/// layer or managed policy.
pub fn managed_policy_for_root(root: &Path) -> Result<EffectiveManaged, ConfigError> {
    let layers = Layers::discover(root, None);
    Ok(resolve(&layers)?.config().managed.clone())
}

/// Explain a table as the merged values of its children.
///
/// The layer reported is the highest-precedence layer among the children. A
/// table can be touched by more than one layer, and the layer that set a child
/// is not the alphabetically last child's: `git` may take `history` from the
/// workspace while `lane_prefix` still comes from the built-in defaults. Key
/// order is not precedence order, so it cannot choose the answer. The children
/// carry their own provenance when asked individually.
fn subtree(
    key: &str,
    prefix: &str,
    descendants: &[(&String, &Vec<Setting>)],
    consulted: &[Origin],
) -> Explanation {
    let mut rendered = Vec::new();
    let mut layer = Origin::Builtin;
    let mut best: Option<usize> = None;
    for (path, settings) in descendants {
        let Some(effective) = settings.last() else {
            continue;
        };
        let leaf = path.strip_prefix(prefix).unwrap_or(path);
        rendered.push(format!("{leaf} = {}", effective.value));
        let rank = consulted
            .iter()
            .rposition(|origin| origin == &effective.layer)
            .unwrap_or(0);
        if best.is_none_or(|best| rank > best) {
            layer = effective.layer.clone();
            best = Some(rank);
        }
    }
    Explanation {
        key: key.to_owned(),
        value: format!("{{ {} }}", rendered.join(", ")),
        layer,
        alternatives: Vec::new(),
    }
}

/// Insert a dotted path into a table, creating intermediate tables.
fn insert_dotted(table: &mut Table, path: &str, value: Value) {
    match path.split_once('.') {
        None => {
            table.insert(path.to_owned(), value);
        }
        Some((head, rest)) => {
            let entry = table
                .entry(head.to_owned())
                .or_insert_with(|| Value::Table(Table::new()));
            if let Value::Table(child) = entry {
                insert_dotted(child, rest, value);
            }
        }
    }
}

/// Render a TOML value for display.
///
/// A string prints bare: an operator reading `git.history = merge` is reading
/// what they would have typed, and the quotes would be noise. That makes the
/// rendering lossy, which is why it is only ever display: a rendered value is
/// never re-read as configuration.
fn render(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Boolean(flag) => flag.to_string(),
        Value::Datetime(datetime) => datetime.to_string(),
        Value::Array(items) => {
            let rendered: Vec<String> = items.iter().map(render).collect();
            format!("[{}]", rendered.join(", "))
        }
        Value::Table(table) => {
            let rendered: Vec<String> = table
                .iter()
                .map(|(key, value)| format!("{key} = {}", render(value)))
                .collect();
            format!("{{ {} }}", rendered.join(", "))
        }
    }
}

/// Deep-merge `overlay` into `base`: tables merge, everything else replaces.
fn merge_into(base: &mut Table, overlay: &Table) {
    for (key, value) in overlay {
        match (base.get_mut(key), value) {
            (Some(Value::Table(base_table)), Value::Table(overlay_table)) => {
                merge_into(base_table, overlay_table);
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Flatten a document into its leaf paths and rendered values.
fn leaves(table: &Table, prefix: &str, out: &mut Vec<(String, String)>) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Table(child) if !child.is_empty() => leaves(child, &path, out),
            _ => out.push((path, render(value))),
        }
    }
}

/// Build one document per `--set` flag.
///
/// One document per flag, rather than one document for all of them, so that
/// each key keeps the flag that set it: a single merged document would
/// attribute every flag-set key to whichever flag came last, and `explain`
/// would then name the wrong flag.
///
/// Each value is read as a TOML scalar so that `--set coverage.enabled=false`
/// sets a boolean and `--set git.history=merge` sets a string. A bare word that
/// TOML would not accept is taken as a string, which is what an operator
/// typing `--set git.history=squash` means.
fn flag_documents(
    flags: &[(String, String)],
    known: &std::collections::BTreeSet<String>,
) -> Result<Vec<Document>, ConfigError> {
    let mut documents = Vec::with_capacity(flags.len());
    for (key, raw) in flags {
        let mut table = Table::new();
        insert_dotted(&mut table, key, parse_flag_value(raw));
        documents.push(Document::from_table(
            Origin::SessionFlag {
                flag: format!("{key}={raw}"),
            },
            table,
            known,
        )?);
    }
    Ok(documents)
}

/// Read one flag value as TOML, falling back to a string.
fn parse_flag_value(raw: &str) -> Value {
    let wrapped = format!("value = {raw}");
    if let Ok(table) = wrapped.parse::<Table>()
        && let Some(value) = table.get("value")
    {
        return value.clone();
    }
    Value::String(raw.to_owned())
}

/// Read OpenCode-shaped `providers.json` and PI-shaped `models.json` documents
/// from a layer directory and convert them to configuration table fragments.
type TemplateParser = fn(
    &str,
) -> Result<
    crate::replen_config::providers::ProviderTemplate,
    crate::replen_config::providers::TemplateError,
>;

fn read_provider_documents(dir: &Path) -> Result<Vec<(PathBuf, toml::value::Table)>, ConfigError> {
    let mut documents = Vec::new();
    let candidates: [(&str, TemplateParser); 2] = [
        (
            "providers.json",
            crate::replen_config::providers::opencode::parse,
        ),
        ("models.json", crate::replen_config::providers::pi::parse),
    ];
    for (filename, parser) in candidates {
        let path = dir.join(filename);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            origin: Origin::file(&path),
            line: crate::replen_config::error::Line::unknown(),
            source,
        })?;
        let origin = Origin::file(&path);
        reject_secret_json(&origin, &text)?;
        let template = parser(&text).map_err(|error| ConfigError::Invalid {
            origin,
            line: crate::replen_config::error::Line::unknown(),
            message: error.to_string(),
        })?;
        documents.push((path, template.to_config_table()));
    }
    Ok(documents)
}

/// Read every `.toml` file in a layer directory, in file-name order, skipping
/// the ones another crate owns.
fn read_directory(source: Source<'_>) -> Result<Vec<(PathBuf, String)>, ConfigError> {
    let dir = source.directory;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ConfigError::Read {
                origin: Origin::file(dir),
                line: crate::replen_config::error::Line::unknown(),
                source,
            });
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            origin: Origin::file(dir),
            line: crate::replen_config::error::Line::unknown(),
            source,
        })?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
            && path.is_file()
            && !source.is_foreign(&path)
        {
            paths.push(path);
        }
    }
    paths.sort();

    let mut documents = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            origin: Origin::file(&path),
            line: crate::replen_config::error::Line::unknown(),
            source,
        })?;
        documents.push((path, text));
    }
    Ok(documents)
}

/// Validate the managed policy directory and read its TOML files.
///
/// The managed location must be a real directory (not a symlink) and must not
/// be writable by group or other. In the production location it must also be
/// owned by root on Unix. Files must be regular, non-symlink and not
/// group/other writable. A missing production directory means no managed
/// policy; a missing explicitly configured directory is an error.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ManagedLocation {
    Default,
    Explicit,
}

impl ManagedLocation {
    const fn is_default(self) -> bool {
        matches!(self, Self::Default)
    }
}

fn read_managed_directory(
    dir: &Path,
    location: ManagedLocation,
) -> Result<Vec<(PathBuf, String)>, ConfigError> {
    let origin = Origin::managed(dir);
    let metadata = match std::fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && location.is_default() => {
            return Ok(Vec::new());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ConfigError::Invalid {
                origin,
                line: crate::replen_config::error::Line::unknown(),
                message: String::from(
                    "the managed policy directory does not exist; fix its path or remove the managed source",
                ),
            });
        }
        Err(source) => {
            return Err(ConfigError::Read {
                origin,
                line: crate::replen_config::error::Line::unknown(),
                source,
            });
        }
    };
    check_managed_directory(dir, &metadata, location, &origin)?;
    let entries = std::fs::read_dir(dir).map_err(|source| ConfigError::Read {
        origin: origin.clone(),
        line: crate::replen_config::error::Line::unknown(),
        source,
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            source,
        })?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut documents = Vec::new();
    for path in paths {
        let origin = Origin::managed(&path);
        check_managed_file(&path, location, &origin)?;
        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            origin,
            line: crate::replen_config::error::Line::unknown(),
            source,
        })?;
        documents.push((path, text));
    }
    Ok(documents)
}

/// Check that the managed directory is a real, non-writable directory.
fn check_managed_directory(
    dir: &Path,
    metadata: &std::fs::Metadata,
    location: ManagedLocation,
    origin: &Origin,
) -> Result<(), ConfigError> {
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: String::from("managed policy must be a real directory, not a symlink or file"),
        });
    }
    #[cfg(not(unix))]
    let _ = (dir, location);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 {
            return Err(ConfigError::Invalid {
                origin: origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: format!(
                    "managed policy directory {} is group/other writable (mode {:o}); make it read-only to non-admins (for example 0555)",
                    dir.display(),
                    mode & 0o777
                ),
            });
        }
        if location.is_default() && metadata.uid() != 0 {
            return Err(ConfigError::Invalid {
                origin: origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: format!(
                    "managed policy directory {} is not owned by root (uid {}); only an administrator may control it",
                    dir.display(),
                    metadata.uid()
                ),
            });
        }
    }
    Ok(())
}

/// Check that a managed TOML file is a regular, non-writable file.
fn check_managed_file(
    path: &Path,
    location: ManagedLocation,
    origin: &Origin,
) -> Result<(), ConfigError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|source| ConfigError::Read {
        origin: origin.clone(),
        line: crate::replen_config::error::Line::unknown(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: String::from(
                "managed policy files must be regular files, not symlinks or directories",
            ),
        });
    }
    #[cfg(not(unix))]
    let _ = location;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 {
            return Err(ConfigError::Invalid {
                origin: origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: format!(
                    "managed policy file {} is group/other writable (mode {:o}); make it read-only to non-admins (for example 0444)",
                    path.display(),
                    mode & 0o777
                ),
            });
        }
        if location.is_default() && metadata.uid() != 0 {
            return Err(ConfigError::Invalid {
                origin: origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: format!(
                    "managed policy file {} is not owned by root (uid {})",
                    path.display(),
                    metadata.uid()
                ),
            });
        }
    }
    Ok(())
}

fn managed_name_allowed(allowed: &[String], name: &str) -> bool {
    allowed.iter().any(|entry| entry == "*" || entry == name)
}

fn validate_managed_lists(
    managed: &crate::replen_config::schema::Managed,
    origin: &Origin,
) -> Result<(), ConfigError> {
    for (key, values) in [
        (
            "managed.allowed_providers",
            managed.allowed_providers.as_ref(),
        ),
        ("managed.allowed_models", managed.allowed_models.as_ref()),
        ("managed.allowed_tools", managed.allowed_tools.as_ref()),
        ("managed.allowed_plugins", managed.allowed_plugins.as_ref()),
        (
            "managed.allowed_mcp_servers",
            managed.allowed_mcp_servers.as_ref(),
        ),
        (
            "managed.blocked_interceptors",
            managed.blocked_interceptors.as_ref(),
        ),
    ] {
        let Some(values) = values else { continue };
        let mut seen = std::collections::BTreeSet::new();
        for value in values {
            if value.trim().is_empty() {
                return Err(ConfigError::Invalid {
                    origin: origin.clone(),
                    line: crate::replen_config::error::Line::unknown(),
                    message: format!("{key} contains an empty name"),
                });
            }
            if !seen.insert(value.as_str()) {
                return Err(ConfigError::Invalid {
                    origin: origin.clone(),
                    line: crate::replen_config::error::Line::unknown(),
                    message: format!("{key} contains duplicate name {value:?}"),
                });
            }
        }
    }
    Ok(())
}

fn apply_managed_limits(
    config: &mut Config,
    managed_source: Option<&Path>,
) -> Result<(), ConfigError> {
    let Some(managed) = config.managed.clone() else {
        return Ok(());
    };
    let origin = managed_source.map_or(Origin::Builtin, Origin::managed);
    validate_managed_lists(&managed, &origin)?;
    if let Some(allowed) = &managed.allowed_providers {
        if let Some(providers) = &mut config.providers
            && let Some(catalog) = &mut providers.catalog
        {
            catalog.retain(|name, _| managed_name_allowed(allowed, name));
        }
        if let Some(routing) = &mut config.routing {
            if let Some(approved) = &mut routing.approved {
                approved.retain(|name| managed_name_allowed(allowed, name));
            }
            if let Some(models) = &mut routing.models {
                models.retain(|_, model| {
                    model
                        .provider
                        .as_deref()
                        .is_some_and(|provider| managed_name_allowed(allowed, provider))
                });
            }
        }
    }
    if let Some(allowed) = &managed.allowed_models
        && let Some(routing) = &mut config.routing
    {
        if let Some(models) = &mut routing.models {
            models.retain(|name, _| managed_name_allowed(allowed, name));
        }
        if let Some(roles) = &mut routing.roles {
            for names in roles.values_mut() {
                names.retain(|model| managed_name_allowed(allowed, model));
            }
        }
    }
    if let Some(allowed) = &managed.allowed_tools {
        if let Some(tools) = &mut config.tools
            && let Some(backends) = &mut tools.backends
        {
            backends.retain(|name, _| managed_name_allowed(allowed, name));
        }
        if let Some(extensions) = &mut config.extensions
            && let Some(tools) = &mut extensions.tools
        {
            tools.retain(|name, _| managed_name_allowed(allowed, name));
        }
    }
    if let Some(allowed) = &managed.allowed_plugins
        && let Some(extensions) = &mut config.extensions
        && let Some(plugins) = &mut extensions.plugins
    {
        plugins.retain(|name, _| managed_name_allowed(allowed, name));
    }
    if let Some(allowed) = &managed.allowed_mcp_servers
        && let Some(mcp) = &mut config.mcp
        && let Some(servers) = &mut mcp.servers
    {
        servers.retain(|name, _| managed_name_allowed(allowed, name));
    }
    Ok(())
}

/// Resolve the layers into one effective configuration.
///
/// # Errors
///
/// [`ConfigError::Read`] when a layer directory or file cannot be read,
/// [`ConfigError::Syntax`] when a layer is not TOML,
/// [`ConfigError::UnknownKey`] when a layer carries a key the schema does not
/// know, [`ConfigError::Invalid`] when a value does not fit the schema or
/// a model's 'efforts' list is malformed (empty, blank or duplicate),
/// naming the model,
/// [`ConfigError::Version`] when a layer names a schema version this build
/// cannot read, and [`ConfigError::Incomplete`] when the built-in defaults are
/// missing a table or a field.
pub fn resolve(layers: &Layers) -> Result<Resolved, ConfigError> {
    let builtin = defaults_table()?;
    let known = known_paths(&builtin);

    let mut state = ResolveState {
        merged: builtin.clone(),
        settings: BTreeMap::new(),
        consulted: Vec::new(),
        permission_layers: Vec::new(),
        warnings: Vec::new(),
    };
    if let Some(legacy) = layers
        .legacy_global
        .as_deref()
        .filter(|legacy| layers.global.as_deref() != Some(legacy))
    {
        state.warnings.push(format!(
            "legacy global config {} is deprecated; run `replen config migrate --legacy-global` to move it into the canonical global layer",
            legacy.display()
        ));
    }

    // The built-in layer first, so every key has a value and a provenance.
    record(&builtin, &Origin::Builtin, &mut state.settings);
    state.consulted.push(Origin::Builtin);
    if let Some(permissions) = defaults()?.permissions {
        state.permission_layers.push(PermissionLayer {
            origin: Origin::Builtin,
            permissions,
        });
    }

    merge_layer_sources(layers, &known, &mut state)?;
    merge_flag_documents(&layers.flags, &known, &mut state)?;
    merge_managed_layer(layers, &known, &mut state)?;

    let managed_source = layers.managed.clone();
    let mut fragment: Config =
        Value::Table(state.merged)
            .try_into()
            .map_err(|error| ConfigError::Invalid {
                origin: Origin::Builtin,
                line: crate::replen_config::error::Line::unknown(),
                message: error.message().to_owned(),
            })?;
    apply_managed_limits(&mut fragment, managed_source.as_deref())?;

    check_schema_bounds(&fragment, &state.settings)?;
    validate_secret_fields(&fragment, &state.settings)?;

    let config =
        Effective::from_config(fragment).map_err(|source| ConfigError::Incomplete { source })?;
    validate_model_efforts(&config, &state.settings)?;
    validate_extension_targets(&config, &state.settings)?;

    Ok(Resolved {
        config,
        settings: state.settings,
        consulted: state.consulted,
        permission_layers: state.permission_layers,
        managed_source,
        warnings: state.warnings,
    })
}

/// The mutable tables and provenance collected while resolving layers.
struct ResolveState {
    merged: Table,
    settings: BTreeMap<String, Vec<Setting>>,
    consulted: Vec<Origin>,
    permission_layers: Vec<PermissionLayer>,
    warnings: Vec<String>,
}

/// Merge every user, workspace and project source into the state.
fn merge_layer_sources(
    layers: &Layers,
    known: &BTreeSet<String>,
    state: &mut ResolveState,
) -> Result<(), ConfigError> {
    for source in layers.sources() {
        // One layer is one policy, so its documents merge first and the typed
        // table is taken from that merge. `Setting.value` is a display string;
        // the broker needs the list and the enumeration, not the rendering.
        let mut layer_table = Table::new();
        let mut layer_origin: Option<Origin> = None;
        for (path, text) in read_directory(source)? {
            let origin = Origin::file(path);
            let document = Document::parse(origin.clone(), &text, known)?;
            reject_secret_values(&origin, &document.table)?;
            check_version(&document, &origin)?;
            if document.table.contains_key("managed") {
                return Err(ConfigError::Invalid {
                    origin,
                    line: crate::replen_config::error::Line::unknown(),
                    message: String::from(
                        "the [managed] table is accepted only from the managed policy layer; a user, workspace or project file cannot set it",
                    ),
                });
            }
            if document.table.contains_key("permissions") {
                layer_origin = Some(origin.clone());
            }
            record(&document.table, &origin, &mut state.settings);
            merge_into(&mut layer_table, &document.table);
            merge_into(&mut state.merged, &document.table);
            state.consulted.push(origin);
        }
        for (path, template_table) in read_provider_documents(source.directory)? {
            let origin = Origin::file(path);
            record(&template_table, &origin, &mut state.settings);
            merge_into(&mut layer_table, &template_table);
            merge_into(&mut state.merged, &template_table);
            state.consulted.push(origin);
        }
        if let Some(origin) = layer_origin
            && let Some(permissions) = permissions_of(&origin, &layer_table)?
        {
            state.permission_layers.push(PermissionLayer {
                origin,
                permissions,
            });
        }
    }
    Ok(())
}

/// Merge the session flag documents into the state.
fn merge_flag_documents(
    flags: &[(String, String)],
    known: &BTreeSet<String>,
    state: &mut ResolveState,
) -> Result<(), ConfigError> {
    let mut flag_table = Table::new();
    let mut flag_origin: Option<Origin> = None;
    for document in flag_documents(flags, known)? {
        reject_secret_values(&document.origin, &document.table)?;
        check_version(&document, &document.origin)?;
        if document.table.contains_key("managed") {
            return Err(ConfigError::Invalid {
                origin: document.origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: String::from(
                    "the [managed] table is accepted only from the managed policy layer; a session flag cannot override it",
                ),
            });
        }
        if document.table.contains_key("permissions") {
            flag_origin = Some(document.origin.clone());
        }
        record(&document.table, &document.origin, &mut state.settings);
        merge_into(&mut flag_table, &document.table);
        merge_into(&mut state.merged, &document.table);
        state.consulted.push(document.origin);
    }
    if let Some(origin) = flag_origin
        && let Some(permissions) = permissions_of(&origin, &flag_table)?
    {
        state.permission_layers.push(PermissionLayer {
            origin,
            permissions,
        });
    }
    Ok(())
}

/// Merge the managed policy directory into the state.
fn merge_managed_layer(
    layers: &Layers,
    known: &BTreeSet<String>,
    state: &mut ResolveState,
) -> Result<(), ConfigError> {
    let Some(directory) = layers.managed.as_deref() else {
        return Ok(());
    };
    let mut layer_table = Table::new();
    let mut layer_origin: Option<Origin> = None;
    let location = if layers.managed_default {
        ManagedLocation::Default
    } else {
        ManagedLocation::Explicit
    };
    for (path, text) in read_managed_directory(directory, location)? {
        let origin = Origin::managed(path);
        let document = Document::parse(origin.clone(), &text, known)?;
        reject_secret_values(&origin, &document.table)?;
        check_version(&document, &origin)?;
        if document.table.contains_key("permissions") {
            layer_origin = Some(origin.clone());
        }
        record(&document.table, &origin, &mut state.settings);
        merge_into(&mut layer_table, &document.table);
        merge_into(&mut state.merged, &document.table);
        state.consulted.push(origin);
    }
    if let Some(origin) = layer_origin
        && let Some(permissions) = permissions_of(&origin, &layer_table)?
    {
        state.permission_layers.push(PermissionLayer {
            origin,
            permissions,
        });
    }
    Ok(())
}

fn check_schema_bounds(
    fragment: &Config,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    if let Some(version) = fragment.version {
        let origin = settings
            .get("version")
            .and_then(|entries| entries.last())
            .map_or(Origin::Builtin, |setting| setting.layer.clone());
        version
            .check(SCHEMA)
            .map_err(|source| ConfigError::Version { origin, source })?;
    }
    if let Some(schema_version) = fragment.schema_version
        && schema_version > crate::replen_config::bootstrap::CURRENT_SCHEMA_VERSION
    {
        let origin = settings
            .get("schema_version")
            .and_then(|entries| entries.last())
            .map_or(Origin::Builtin, |setting| setting.layer.clone());
        return Err(ConfigError::Invalid {
            origin,
            line: crate::replen_config::error::Line::unknown(),
            message: format!(
                "schema_version {schema_version} is newer than supported version {}",
                crate::replen_config::bootstrap::CURRENT_SCHEMA_VERSION
            ),
        });
    }
    Ok(())
}

/// Refuse a malformed 'efforts' list in the model catalogue, naming the model.
///
/// Validation lives here, at resolution, rather than in the serde shape:
/// the deserializer can refuse a wrong type, but it cannot say which model
/// an entry belongs to without unfolding the whole path, and it cannot
/// name the layer that set the effective value (arrays replace across
/// layers, so only the winning layer's list is the effective one). The
/// provenance recorded in 'settings' names that layer.
///
/// What is bad, and is refused by name: an empty list ('efforts = []' -
/// the explicit spelling of "offers none" is the absent member, so an
/// empty list is an accident, not a declaration), a blank entry (empty or
/// whitespace only), and a duplicate entry. Entries are otherwise the
/// operator's open vocabulary, preserved exactly as written: no entry is
/// spell-checked against a provider here. A model with no 'efforts'
/// member is not refused; it offers none.
fn validate_model_efforts(
    config: &Effective,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    for (name, route) in &config.routing.models {
        let Some(efforts) = &route.efforts else {
            continue;
        };
        let key = format!("routing.models.{name}.efforts");
        let origin = settings
            .get(&key)
            .and_then(|entries| entries.last())
            .map_or(Origin::Builtin, |setting| setting.layer.clone());
        let refuse = |message: String| ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message,
        };
        if efforts.is_empty() {
            return Err(refuse(format!(
                "model '{name}' declares an empty 'efforts' list; omit 'efforts' to offer none (in '{key}')"
            )));
        }
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for entry in efforts {
            if entry.trim().is_empty() {
                return Err(refuse(format!(
                    "model '{name}' declares a blank entry in 'efforts'; every level must be named (in '{key}')"
                )));
            }
            if !seen.insert(entry.as_str()) {
                return Err(refuse(format!(
                    "model '{name}' declares the effort level '{entry}' more than once in 'efforts' (in '{key}')"
                )));
            }
        }
    }
    Ok(())
}

/// Refuse an empty or duplicate `[extensions.*.<name>].targets` list.
fn validate_extension_targets(
    config: &Effective,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    let check = |kind: &str,
                 settings_map: &BTreeMap<
        String,
        crate::replen_config::schema::EffectiveExtensionSettings,
    >|
     -> Result<(), ConfigError> {
        for (name, entry) in settings_map {
            let Some(targets) = &entry.targets else {
                continue;
            };
            let key = format!("extensions.{kind}.{name}.targets");
            let origin = settings
                .get(&key)
                .and_then(|entries| entries.last())
                .map_or(Origin::Builtin, |setting| setting.layer.clone());
            if targets.is_empty() {
                return Err(ConfigError::Invalid {
                    origin,
                    line: crate::replen_config::error::Line::unknown(),
                    message: format!(
                        "extension '{name}' declares an empty targets list; omit targets to keep the manifest set (in '{key}')"
                    ),
                });
            }
            let mut seen = std::collections::BTreeSet::new();
            for target in targets {
                if !seen.insert(*target) {
                    return Err(ConfigError::Invalid {
                        origin,
                        line: crate::replen_config::error::Line::unknown(),
                        message: format!(
                            "extension '{name}' repeats target '{}' (in '{key}')",
                            target.as_str()
                        ),
                    });
                }
            }
        }
        Ok(())
    };
    check("tools", &config.extensions.tools)?;
    check("plugins", &config.extensions.plugins)?;
    Ok(())
}

/// Whether a string carries a recognizable secret-shaped token.
///
/// This is a last guard for values in fields whose names are legitimate, such
/// as an MCP argument or a provider URL path. It never prints the value in a
/// refusal, because echoing a token is the disclosure it prevents.
fn secret_shaped(text: &str) -> bool {
    if text.contains("PRIVATE KEY-----") {
        return true;
    }
    let bytes = text.as_bytes();
    let prefixed = |prefix: &str, min: usize| -> bool {
        let mut index = 0;
        while let Some(found) = text[index..].find(prefix) {
            let start = index + found + prefix.len();
            let tail = bytes.get(start..).unwrap_or_default();
            let count = tail
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                .count();
            if count >= min {
                return true;
            }
            index = start;
        }
        false
    };
    prefixed("ghp_", 30)
        || prefixed("gho_", 30)
        || prefixed("ghu_", 30)
        || prefixed("ghs_", 30)
        || prefixed("ghr_", 30)
        || prefixed("github_pat_", 40)
        || prefixed("AKIA", 16)
        || prefixed("sk-", 16)
        || prefixed("pk-", 16)
        || prefixed("xoxb-", 20)
        || prefixed("xoxp-", 20)
        || prefixed("AIza", 30)
}

fn reject_secret_toml_value(origin: &Origin, value: &toml::Value) -> Result<(), ConfigError> {
    match value {
        toml::Value::String(text) if secret_shaped(text) => Err(ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: "the value looks like a secret token; configuration stores broker references (environment variable names or credential keys), never credential values"
                .to_owned(),
        }),
        toml::Value::Array(items) => {
            for item in items {
                reject_secret_toml_value(origin, item)?;
            }
            Ok(())
        }
        toml::Value::Table(table) => {
            for child in table.values() {
                reject_secret_toml_value(origin, child)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Refuse any string value in one parsed document that is a secret token.
fn reject_secret_values(origin: &Origin, table: &Table) -> Result<(), ConfigError> {
    for value in table.values() {
        reject_secret_toml_value(origin, value)?;
    }
    Ok(())
}

fn reject_secret_json(origin: &Origin, text: &str) -> Result<(), ConfigError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: format!("the provider document is not valid JSON: {error}"),
        })?;
    let mut stack = vec![&value];
    while let Some(current) = stack.pop() {
        match current {
            serde_json::Value::String(text) if secret_shaped(text) => {
                return Err(ConfigError::Invalid {
                    origin: origin.clone(),
                    line: crate::replen_config::error::Line::unknown(),
                    message: "the provider document contains a secret-shaped value; declare environment variable names or broker credential keys instead"
                        .to_owned(),
                });
            }
            serde_json::Value::Array(items) => stack.extend(items),
            serde_json::Value::Object(map) => stack.extend(map.values()),
            _ => {}
        }
    }
    Ok(())
}

fn invalid_at(
    settings: &BTreeMap<String, Vec<Setting>>,
    key: &str,
    fallback: &Origin,
    message: String,
) -> ConfigError {
    let origin = settings
        .get(key)
        .and_then(|entries| entries.last())
        .map_or_else(|| fallback.clone(), |setting| setting.layer.clone());
    ConfigError::Invalid {
        origin,
        line: crate::replen_config::error::Line::unknown(),
        message,
    }
}

fn looks_like_env_name(text: &str) -> bool {
    let mut characters = text.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first == '_' || first.is_ascii_uppercase())
        && characters.all(|character| {
            character == '_' || character.is_ascii_uppercase() || character.is_ascii_digit()
        })
}

fn valid_broker_key(text: &str) -> bool {
    let segments: Vec<&str> = text.split('.').collect();
    segments.len() >= 2
        && segments.iter().all(|segment| {
            let mut characters = segment.chars();
            let Some(first) = characters.next() else {
                return false;
            };
            first.is_ascii_lowercase()
                && characters.all(|character| {
                    character.is_ascii_lowercase()
                        || character.is_ascii_digit()
                        || matches!(character, '_' | '-')
                })
        })
}

#[derive(Clone, Copy)]
enum EnvReference {
    Allowed,
    BrokerOnly,
}

impl EnvReference {
    const fn allows_env(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

fn validate_credential_reference(
    settings: &BTreeMap<String, Vec<Setting>>,
    key: &str,
    fallback: &Origin,
    value: &str,
    reference: EnvReference,
) -> Result<(), ConfigError> {
    let allow_env = reference.allows_env();
    if secret_shaped(value)
        || value.contains(char::is_whitespace)
        || value.contains('=')
        || value.contains(':')
        || value.contains('/')
        || value.contains('@')
    {
        return Err(invalid_at(
            settings,
            key,
            fallback,
            format!(
                "`{key}` names a credential value, not a reference; use an environment variable name or a lowercase dotted broker key"
            ),
        ));
    }
    if valid_broker_key(value) || (allow_env && looks_like_env_name(value)) {
        return Ok(());
    }
    Err(invalid_at(
        settings,
        key,
        fallback,
        format!(
            "`{key}` must be {} or a lowercase dotted broker key, never a token",
            if allow_env {
                "an uppercase environment variable name"
            } else {
                "a lowercase dotted broker key such as `mcp.docs`"
            }
        ),
    ))
}

#[derive(Clone, Copy)]
enum EndpointCredential {
    Absent,
    Present,
}

#[derive(Clone, Copy)]
enum CleartextLocal {
    Refused,
    Allowed,
}

#[derive(Clone, Copy)]
enum SchemeRequirement {
    Optional,
    Required,
}

#[derive(Clone, Copy)]
struct EndpointPolicy {
    credential: EndpointCredential,
    cleartext_local: CleartextLocal,
    scheme: SchemeRequirement,
}

fn validate_endpoint_url(
    settings: &BTreeMap<String, Vec<Setting>>,
    key: &str,
    fallback: &Origin,
    url: &str,
    policy: EndpointPolicy,
) -> Result<(), ConfigError> {
    let refuse = |message: String| invalid_at(settings, key, fallback, message);
    let Some((scheme, rest)) = url.split_once("://") else {
        if matches!(policy.scheme, SchemeRequirement::Required) {
            return Err(refuse(format!(
                "`{key}` must start with http:// or https://"
            )));
        }
        // Provider endpoint syntax is validated by the transport so the
        // `models explain` report can print the same refusal a run would.
        return Ok(());
    };
    if !matches!(scheme, "http" | "https") {
        return Err(refuse(format!(
            "`{key}` scheme `{scheme}` must be http or https"
        )));
    }
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err(refuse(format!("`{key}` has no valid host")));
    }
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.contains('@') {
        return Err(refuse(format!(
            "`{key}` must not carry userinfo; use a broker credential key"
        )));
    }
    if let Some((_, query)) = rest.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        for pair in query.split('&') {
            let parameter = pair.split('=').next().unwrap_or(pair).to_ascii_lowercase();
            if matches!(
                parameter.as_str(),
                "token"
                    | "access_token"
                    | "api_key"
                    | "api-key"
                    | "apikey"
                    | "key"
                    | "secret"
                    | "password"
            ) {
                return Err(refuse(format!(
                    "`{key}` query parameter `{parameter}` looks like a credential; use a broker credential key"
                )));
            }
        }
    }
    if matches!(policy.credential, EndpointCredential::Present) && scheme == "http" {
        let local = authority
            .split(':')
            .next()
            .is_some_and(|host| matches!(host, "127.0.0.1" | "localhost" | "[::1]"));
        if !(matches!(policy.cleartext_local, CleartextLocal::Allowed) && local) {
            return Err(refuse(format!(
                "`{key}` sends a credential over cleartext http; use https"
            )));
        }
    }
    Ok(())
}

/// Enforce the no-secrets contract on typed configuration fields.
fn validate_secret_fields(
    fragment: &Config,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    validate_catalog_secret_fields(fragment, settings)?;
    validate_mcp_secret_fields(fragment, settings)
}

fn validate_catalog_secret_fields(
    fragment: &Config,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    let fallback = Origin::Builtin;
    if let Some(providers) = &fragment.providers
        && let Some(catalog) = &providers.catalog
    {
        for (name, entry) in catalog {
            if let Some(url) = &entry.base_url {
                let key = format!("providers.catalog.{name}.base_url");
                let local_cleartext =
                    entry.kind == Some(crate::replen_config::schema::ProviderKind::Local);
                let credential = if entry.credential.is_some() {
                    EndpointCredential::Present
                } else {
                    EndpointCredential::Absent
                };
                let cleartext_local = if local_cleartext {
                    CleartextLocal::Allowed
                } else {
                    CleartextLocal::Refused
                };
                validate_endpoint_url(
                    settings,
                    &key,
                    &fallback,
                    url,
                    EndpointPolicy {
                        credential,
                        cleartext_local,
                        scheme: SchemeRequirement::Optional,
                    },
                )?;
            }
            if let Some(credential) = &entry.credential {
                let key = format!("providers.catalog.{name}.credential");
                validate_credential_reference(
                    settings,
                    &key,
                    &fallback,
                    credential,
                    EnvReference::Allowed,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_mcp_secret_fields(
    fragment: &Config,
    settings: &BTreeMap<String, Vec<Setting>>,
) -> Result<(), ConfigError> {
    let fallback = Origin::Builtin;
    if let Some(mcp) = &fragment.mcp
        && let Some(servers) = &mcp.servers
    {
        for (name, server) in servers {
            if let Some(env) = &server.env {
                let mut seen = std::collections::BTreeSet::new();
                let key = format!("mcp.servers.{name}.env");
                for variable in env {
                    if variable == "*"
                        || variable.contains('=')
                        || variable.contains(' ')
                        || !(looks_like_env_name(variable) || {
                            let mut chars = variable.chars();
                            chars
                                .next()
                                .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
                                && chars.all(|character| {
                                    character == '_' || character.is_ascii_alphanumeric()
                                })
                        })
                    {
                        return Err(invalid_at(
                            settings,
                            &key,
                            &fallback,
                            format!(
                                "`{key}` entry `{variable}` must be an environment variable name; list names only"
                            ),
                        ));
                    }
                    if !seen.insert(variable) {
                        return Err(invalid_at(
                            settings,
                            &key,
                            &fallback,
                            format!("`{key}` lists `{variable}` more than once"),
                        ));
                    }
                }
            }
            if let Some(credential) = &server.credential {
                let key = format!("mcp.servers.{name}.credential");
                validate_credential_reference(
                    settings,
                    &key,
                    &fallback,
                    credential,
                    EnvReference::BrokerOnly,
                )?;
            }
            if let Some(url) = &server.url {
                let key = format!("mcp.servers.{name}.url");
                let credential = if server.credential.is_some() {
                    EndpointCredential::Present
                } else {
                    EndpointCredential::Absent
                };
                validate_endpoint_url(
                    settings,
                    &key,
                    &fallback,
                    url,
                    EndpointPolicy {
                        credential,
                        cleartext_local: CleartextLocal::Refused,
                        scheme: SchemeRequirement::Required,
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Refuse a document that declares a schema version this build cannot read.
///
/// Every document is checked, not only the merged fragment: a lower layer's
/// unreadable version must not be hidden by a higher layer that restates the
/// supported one. The bytes in that file still mean something else to its
/// writer, and the refusal names the file that declared it.
fn check_version(document: &Document, origin: &Origin) -> Result<(), ConfigError> {
    if let Some(schema_version) = document
        .table
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        && schema_version > i64::from(crate::replen_config::bootstrap::CURRENT_SCHEMA_VERSION)
    {
        return Err(ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: format!(
                "schema_version {schema_version} is newer than supported version {}",
                crate::replen_config::bootstrap::CURRENT_SCHEMA_VERSION
            ),
        });
    }
    let Some(value) = document.table.get("version") else {
        return Ok(());
    };
    let version: crate::replen_core::Version =
        value
            .clone()
            .try_into()
            .map_err(|error| ConfigError::Invalid {
                origin: origin.clone(),
                line: crate::replen_config::error::Line::unknown(),
                message: error.to_string(),
            })?;
    version
        .check(SCHEMA)
        .map_err(|source| ConfigError::Version {
            origin: origin.clone(),
            source,
        })
}

/// The typed `[permissions]` table a layer's documents built.
///
/// Each document was already validated as a [`Config`], so merging two of them
/// cannot change a value's type. The deserialize is here to give the layer a
/// typed table rather than the display string a [`Setting`] carries.
fn permissions_of(origin: &Origin, table: &Table) -> Result<Option<Permissions>, ConfigError> {
    let Some(value) = table.get("permissions") else {
        return Ok(None);
    };
    value
        .clone()
        .try_into::<Permissions>()
        .map(Some)
        .map_err(|error| ConfigError::Invalid {
            origin: origin.clone(),
            line: crate::replen_config::error::Line::unknown(),
            message: error.message().to_owned(),
        })
}

/// Record one document's leaves as settings.
fn record(table: &Table, origin: &Origin, settings: &mut BTreeMap<String, Vec<Setting>>) {
    let mut found = Vec::new();
    leaves(table, "", &mut found);
    for (path, value) in found {
        settings.entry(path).or_default().push(Setting {
            layer: origin.clone(),
            value,
        });
    }
}

/// Levenshtein distance, for "did you mean".
pub(crate) fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            current[column + 1] = substitution
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_config::schema::{History, ModelPrice, PermissionMode};

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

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

    /// Write one layer file.
    fn write(dir: &Path, name: &str, text: &str) -> TestResult {
        std::fs::write(dir.join(name), text)?;
        Ok(())
    }

    #[test]
    fn the_defaults_carry_every_key() -> TestResult {
        let defaults = defaults()?;
        assert_eq!(
            defaults.git.and_then(|git| git.history),
            Some(History::Merge)
        );
        assert_eq!(
            defaults
                .permissions
                .and_then(|permissions| permissions.mode),
            Some(PermissionMode::Allow)
        );
        assert_eq!(defaults.version, Some(SCHEMA));
        assert_eq!(
            defaults.browser.and_then(|browser| browser.net_allow),
            Some(Vec::new()),
            "the browser grant is empty by default"
        );
        assert_eq!(
            defaults.network.and_then(|network| network.allow),
            Some(Vec::new()),
            "the HTTP capability grant is empty by default"
        );
        Ok(())
    }

    #[test]
    fn the_network_allowlist_comes_from_the_layers() -> TestResult {
        let workspace = temp_dir("network-allow");
        write(
            &workspace,
            "network.toml",
            "[network]\nallow = [\"http://127.0.0.1:8080/data\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        assert_eq!(
            resolved.config().network.allow,
            vec![String::from("http://127.0.0.1:8080/data")]
        );
        let shown = resolved.explain("network.allow")?;
        assert!(shown.value.contains("127.0.0.1:8080"), "{}", shown.value);
        Ok(())
    }

    #[test]
    fn the_browser_net_allowlist_comes_from_the_layers() -> TestResult {
        let workspace = temp_dir("browser-net");
        write(
            &workspace,
            "browser.toml",
            "[browser]\nnet_allow = [\"127.0.0.1:8080\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        assert_eq!(
            resolved.config().browser.net_allow,
            vec![String::from("127.0.0.1:8080")]
        );
        let shown = resolved.explain("browser.net_allow")?;
        assert!(shown.value.contains("127.0.0.1:8080"), "{}", shown.value);
        Ok(())
    }

    #[test]
    fn the_schema_round_trips_through_toml() -> TestResult {
        // Every layer type derives `Serialize` as well as `Deserialize`, so
        // the schema can be written back for `config set` and for a layer
        // this crate generates. Without this test a removed derive compiles
        // until something serializes, and a lossy field passes unnoticed.
        let config = defaults()?;
        let text = toml::to_string(&config)?;
        let parsed: Config = toml::from_str(&text)?;
        assert_eq!(parsed, config);
        Ok(())
    }

    #[test]
    fn later_layers_win_and_provenance_names_the_winner() -> TestResult {
        let workspace = temp_dir("precedence");
        write(&workspace, "git.toml", "[git]\nhistory = \"rebase\"\n")?;
        let resolved = resolve(
            &Layers::new()
                .with_workspace(workspace.path())
                .with_project(workspace.join("project")),
        )?;

        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "rebase");
        assert_eq!(explanation.layer, Origin::file(workspace.join("git.toml")));
        assert_eq!(
            explanation.alternatives,
            vec![Setting {
                layer: Origin::Builtin,
                value: "merge".to_owned(),
            }]
        );
        assert_eq!(resolved.config().git.history, History::Rebase);
        Ok(())
    }

    #[test]
    fn every_layer_is_recorded_in_order() -> TestResult {
        let workspace = temp_dir("order");
        let project = workspace.join("project");
        std::fs::create_dir_all(&project)?;
        write(&workspace, "git.toml", "[git]\nhistory = \"rebase\"\n")?;
        write(&project, "git.toml", "[git]\nhistory = \"squash\"\n")?;

        let resolved = resolve(
            &Layers::new()
                .with_workspace(workspace.path())
                .with_project(&project),
        )?;

        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "squash");
        assert_eq!(explanation.layer, Origin::file(project.join("git.toml")));
        let overridden: Vec<String> = explanation
            .alternatives
            .iter()
            .map(|setting| setting.value.clone())
            .collect();
        assert_eq!(overridden, vec!["merge".to_owned(), "rebase".to_owned()]);
        Ok(())
    }

    #[test]
    fn a_session_flag_beats_every_file() -> TestResult {
        let workspace = temp_dir("flag");
        write(&workspace, "git.toml", "[git]\nhistory = \"rebase\"\n")?;
        let mut layers = Layers::new().with_workspace(workspace.path());
        layers.set("git.history", "squash");

        let resolved = resolve(&layers)?;
        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "squash");
        assert!(
            matches!(&explanation.layer, Origin::SessionFlag { flag } if flag == "git.history=squash"),
            "unexpected: {:?}",
            explanation.layer
        );
        assert_eq!(resolved.config().git.history, History::Squash);
        Ok(())
    }

    #[test]
    fn each_flag_keeps_its_own_provenance() -> TestResult {
        let mut layers = Layers::new();
        layers.set("git.history", "squash");
        layers.set("coverage.enabled", "false");
        let resolved = resolve(&layers)?;

        let history = resolved.explain("git.history")?;
        assert!(
            matches!(&history.layer, Origin::SessionFlag { flag } if flag == "git.history=squash"),
            "unexpected: {:?}",
            history.layer
        );
        let coverage = resolved.explain("coverage.enabled")?;
        assert!(
            matches!(&coverage.layer, Origin::SessionFlag { flag } if flag == "coverage.enabled=false"),
            "unexpected: {:?}",
            coverage.layer
        );
        Ok(())
    }

    #[test]
    fn a_session_flag_is_typed_not_just_a_string() -> TestResult {
        let mut layers = Layers::new();
        layers.set("coverage.enabled", "false");
        let resolved = resolve(&layers)?;
        assert!(!resolved.config().coverage.enabled);
        Ok(())
    }

    #[test]
    fn the_global_layer_is_home_dot_replen() {
        let home = std::ffi::OsStr::new("/home/operator");
        let absolute = std::ffi::OsStr::new("/etc/xdg");

        assert_eq!(
            global_config_dir_in(Some(absolute), Some(home)),
            Some(PathBuf::from("/home/operator").join(WORKSPACE_MARKER)),
            "XDG is not the canonical global root"
        );
        assert_eq!(
            global_config_dir_in(None, Some(home)),
            Some(PathBuf::from("/home/operator").join(WORKSPACE_MARKER))
        );
        assert_eq!(global_config_dir_in(None, None), None);
    }

    #[test]
    fn the_workspace_layer_wins_over_the_global_layer() -> TestResult {
        // The global layer is below the workspace, so a value both set is the
        // workspace's and the global layer is an alternative. Swapping the two
        // sources in `Layers::sources` leaves the value global and this test
        // red, which is what the precedence rule needs a test for.
        let global = temp_dir("global-precedence");
        let workspace = temp_dir("workspace-precedence");
        write(&global, "git.toml", "[git]\nhistory = \"rebase\"\n")?;
        write(&workspace, "git.toml", "[git]\nhistory = \"squash\"\n")?;
        let resolved = resolve(
            &Layers::new()
                .with_global(global.path())
                .with_workspace(workspace.path()),
        )?;

        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "squash");
        assert_eq!(explanation.layer, Origin::file(workspace.join("git.toml")));
        assert_eq!(
            explanation.alternatives,
            vec![
                Setting {
                    layer: Origin::Builtin,
                    value: "merge".to_owned(),
                },
                Setting {
                    layer: Origin::file(global.join("git.toml")),
                    value: "rebase".to_owned(),
                },
            ],
            "the global layer is below the workspace and must be an alternative"
        );
        assert_eq!(resolved.config().git.history, History::Squash);
        assert_eq!(
            resolved.consulted(),
            &[
                Origin::Builtin,
                Origin::file(global.join("git.toml")),
                Origin::file(workspace.join("git.toml")),
            ],
            "the consulted order is the precedence order"
        );
        Ok(())
    }

    #[test]
    fn discover_places_the_workspace_above_the_global_layer() {
        let root = Path::new("/home/operator/workspace");
        let layers = Layers::discover(root, Some("demo"));
        let workspace = root.join(WORKSPACE_MARKER);
        let project = workspace.join("projects").join("demo");

        assert_eq!(layers.global_dir(), global_config_dir().as_deref());
        assert_eq!(layers.workspace_dir(), Some(workspace.as_path()));
        assert_eq!(layers.project_dir(), Some(project.as_path()));

        let directories: Vec<&Path> = layers
            .sources()
            .iter()
            .map(|source| source.directory)
            .collect();
        let first = layers.global_dir();
        let index = first.map_or(0, |global| {
            assert_eq!(directories[0], global, "global layer is first");
            1
        });
        assert_eq!(
            directories[directories.len() - 2..],
            [workspace.as_path(), project.as_path()],
            "workspace and project are the narrowest layers"
        );
        let expected_ancestors: Vec<&Path> =
            layers.ancestors().iter().map(PathBuf::as_path).collect();
        assert_eq!(
            &directories[index..directories.len() - 2],
            expected_ancestors.as_slice(),
            "ancestors sit between the global and workspace layers"
        );
    }

    #[test]
    fn a_missing_layer_directory_is_not_an_error() -> TestResult {
        let missing = temp_dir("missing").join("absent");
        let resolved = resolve(&Layers::new().with_workspace(&missing))?;
        assert_eq!(resolved.consulted(), &[Origin::Builtin]);
        Ok(())
    }

    #[test]
    fn an_unknown_key_in_a_layer_names_the_file_and_the_line() -> TestResult {
        let workspace = temp_dir("unknown");
        write(
            &workspace,
            "git.toml",
            "[git]\nhistory = \"merge\"\nbogus = 1\n",
        )?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("an unknown key must fail");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("git.toml"), "{rendered}");
        assert!(rendered.contains(":3"), "{rendered}");
        assert!(rendered.contains("git.bogus"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_newer_schema_version_is_a_typed_refusal() -> TestResult {
        let workspace = temp_dir("version");
        write(&workspace, "schema.toml", "version = \"9.0\"\n")?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a newer major must be refused");
        };
        assert!(
            matches!(&error, ConfigError::Version { .. }),
            "unexpected: {error}"
        );
        assert!(error.to_string().contains("9.0"), "{error}");
        Ok(())
    }

    #[test]
    fn a_lower_layers_version_mismatch_is_refused() -> TestResult {
        // The merged version is the highest layer's, so checking only the
        // merged fragment would let a workspace's unreadable version hide
        // below a project's readable one. Every document is checked.
        let workspace = temp_dir("version-lower");
        let project = workspace.join("project");
        std::fs::create_dir_all(&project)?;
        write(&workspace, "schema.toml", "version = \"9.0\"\n")?;
        write(&project, "schema.toml", "version = \"1.0\"\n")?;
        let Err(error) = resolve(
            &Layers::new()
                .with_workspace(workspace.path())
                .with_project(&project),
        ) else {
            panic!("a higher layer's readable version must not mask a lower layer's refusal");
        };
        assert!(
            matches!(
                &error,
                ConfigError::Version { origin, .. }
                    if origin == &Origin::file(workspace.join("schema.toml"))
            ),
            "the refusal must name the layer that declared the bad version: {error}"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_explain_key_suggests_the_nearest_known_one() -> TestResult {
        let resolved = resolve(&Layers::new())?;
        let Err(error) = resolved.explain("git.histroy") else {
            panic!("a misspelt key must fail");
        };
        assert!(
            error.to_string().contains("git.history"),
            "no suggestion: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_table_prefix_explains_its_subtree() -> TestResult {
        let resolved = resolve(&Layers::new())?;
        let explanation = resolved.explain("git")?;
        assert!(
            explanation.value.contains("history = merge"),
            "{}",
            explanation.value
        );
        Ok(())
    }

    #[test]
    fn a_table_prefix_reports_the_highest_precedence_layer() -> TestResult {
        // `git` takes `history` from the workspace and `commit_body_width`
        // from the project; `lane_prefix` still comes from the built-in
        // defaults and is the alphabetically last child. Key order must not
        // choose the layer: the project is the highest-precedence layer that
        // touched the table.
        let workspace = temp_dir("subtree-layer");
        let project = workspace.join("project");
        std::fs::create_dir_all(&project)?;
        write(&workspace, "git.toml", "[git]\nhistory = \"squash\"\n")?;
        write(&project, "git.toml", "[git]\ncommit_body_width = 100\n")?;
        let resolved = resolve(
            &Layers::new()
                .with_workspace(workspace.path())
                .with_project(&project),
        )?;

        let explanation = resolved.explain("git")?;
        assert!(
            explanation.value.contains("history = squash"),
            "{}",
            explanation.value
        );
        assert!(
            explanation.value.contains("commit_body_width = 100"),
            "{}",
            explanation.value
        );
        assert_eq!(
            explanation.layer,
            Origin::file(project.join("git.toml")),
            "the project layer is the highest-precedence layer that touched git"
        );
        Ok(())
    }

    #[test]
    fn an_open_map_explains_its_children_not_the_empty_table() -> TestResult {
        let workspace = temp_dir("openmap");
        write(
            &workspace,
            "tools.toml",
            "[tools.backends]\nshell = \"native\"\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let explanation = resolved.explain("tools.backends")?;
        assert!(
            explanation.value.contains("shell = native"),
            "{}",
            explanation.value
        );
        assert_eq!(
            explanation.layer,
            Origin::file(workspace.join("tools.toml"))
        );
        Ok(())
    }

    #[test]
    fn config_toml_with_folded_mcp_resolves() -> TestResult {
        let workspace = temp_dir("folded-mcp");
        write(
            &workspace,
            "config.toml",
            r#"schema_version = 1

[mcp.servers.notes]
transport = "stdio"
command = "notes-mcp"
env = ["HOME"]
"#,
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let explanation = resolved.explain("mcp.servers.notes")?;
        assert!(
            explanation.value.contains("notes-mcp"),
            "{}",
            explanation.value
        );
        assert_eq!(
            explanation.layer,
            Origin::file(workspace.join("config.toml"))
        );
        Ok(())
    }

    #[test]
    fn a_newer_minor_schema_version_is_also_refused() -> TestResult {
        let workspace = temp_dir("minor");
        write(&workspace, "schema.toml", "version = \"1.9\"\n")?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a newer minor must be refused");
        };
        assert!(
            matches!(&error, ConfigError::Version { .. }),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn an_array_replaces_rather_than_concatenates() -> TestResult {
        let workspace = temp_dir("array");
        write(
            &workspace,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.read:src/**\"]\n",
        )?;
        let project = workspace.join("project");
        std::fs::create_dir_all(&project)?;
        write(
            &project,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.write:src/**\"]\n",
        )?;
        let resolved = resolve(
            &Layers::new()
                .with_workspace(workspace.path())
                .with_project(&project),
        )?;
        assert_eq!(
            resolved.config().permissions.allow,
            vec!["fs.write:src/**".to_owned()],
            "a list that grew across layers would make explain lie"
        );
        Ok(())
    }

    #[test]
    fn the_permissions_table_resolves_with_the_layer_that_set_it() -> TestResult {
        // The consumer reads the effective table and the provenance that says
        // which layer wrote it. Both are asserted here because a resolved value
        // with no layer is what makes `permissions.explain` unable to name the
        // rule's origin.
        let workspace = temp_dir("permissions-resolve");
        write(
            &workspace,
            "permissions.toml",
            "[permissions]\n\
             mode = \"deny\"\n\
             allow = [\"fs.read:src/**\"]\n\
             deny = [\"fs.write:.git/**\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let permissions = &resolved.config().permissions;
        assert_eq!(permissions.mode, PermissionMode::Deny);
        assert_eq!(permissions.allow, vec!["fs.read:src/**".to_owned()]);
        assert_eq!(permissions.deny, vec!["fs.write:.git/**".to_owned()]);
        let file = Origin::file(workspace.path().join("permissions.toml"));
        for key in ["permissions.mode", "permissions.allow", "permissions.deny"] {
            assert_eq!(
                resolved.explain(key)?.layer,
                file,
                "`{key}` names the layer that set it"
            );
        }
        Ok(())
    }

    #[test]
    fn the_permissions_layers_keep_every_layer_typed_and_apart() -> TestResult {
        // The effective value is the highest layer's, which is what
        // `config.explain` displays. The broker consumes `permission_layers`,
        // where the global table is still present: a workspace that set `mode`
        // and an empty `deny` list did not replace the wider layer's table.
        let global = temp_dir("permissions-layers-global");
        let workspace = temp_dir("permissions-layers-workspace");
        write(
            &global,
            "permissions.toml",
            "[permissions]\nmode = \"deny\"\n",
        )?;
        write(
            &workspace,
            "permissions.toml",
            "[permissions]\nmode = \"allow\"\ndeny = []\n",
        )?;
        let resolved = resolve(
            &Layers::new()
                .with_global(global.path())
                .with_workspace(workspace.path()),
        )?;

        let layers = resolved.permission_layers();
        assert_eq!(layers.len(), 3, "built-in, global and workspace");
        assert_eq!(layers[0].origin, Origin::Builtin);
        assert_eq!(
            layers[1].origin,
            Origin::file(global.path().join("permissions.toml"))
        );
        assert_eq!(layers[1].permissions.mode, Some(PermissionMode::Deny));
        assert_eq!(
            layers[2].origin,
            Origin::file(workspace.path().join("permissions.toml"))
        );
        assert_eq!(layers[2].permissions.mode, Some(PermissionMode::Allow));
        assert_eq!(
            layers[2].permissions.deny,
            Some(Vec::new()),
            "an empty list is a list the layer wrote, not an absent key"
        );

        // And the effective table still says what the highest layer set,
        // because that is the value `config.explain` has always displayed.
        assert_eq!(resolved.config().permissions.mode, PermissionMode::Allow);
        assert_eq!(
            resolved.config().permissions.deny,
            Vec::<String>::new(),
            "the effective list is the workspace's empty one"
        );
        Ok(())
    }

    #[test]
    fn a_permissions_list_is_typed_not_a_rendering() -> TestResult {
        let workspace = temp_dir("permissions-typed");
        write(
            &workspace,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.read:src/**\", \"fs.write:.git/**\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let layer = resolved
            .permission_layers()
            .last()
            .ok_or("the workspace layer is missing")?;
        assert_eq!(
            layer.permissions.allow,
            Some(vec![
                "fs.read:src/**".to_owned(),
                "fs.write:.git/**".to_owned()
            ]),
            "the accessor hands the consumer the list, not a display string"
        );
        let rendered = resolved.explain("permissions.allow")?.value;
        assert!(
            !rendered.contains('"'),
            "the provenance rendering strips the quotes: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn a_session_flag_is_a_permissions_layer() -> TestResult {
        let mut layers = Layers::new();
        layers.set("permissions.deny", "[\"fs.write:secret/**\"]");
        let resolved = resolve(&layers)?;
        let layer = resolved
            .permission_layers()
            .last()
            .ok_or("the session layer is missing")?;
        assert!(
            matches!(layer.origin, Origin::SessionFlag { .. }),
            "a flag keeps its own origin: {:?}",
            layer.origin
        );
        assert_eq!(
            layer.permissions.deny,
            Some(vec!["fs.write:secret/**".to_owned()])
        );
        Ok(())
    }

    #[test]
    fn provenance_covers_every_leaf() -> TestResult {
        let workspace = temp_dir("provenance");
        // `<marker>/coverage.toml` belongs to `replen-coverage` (V4.8a), so a
        // `[coverage]` setting in the workspace layer lives in the general
        // settings file this crate owns. The provenance question is the same
        // one, whichever file carries the value.
        write(
            &workspace,
            "workspace.toml",
            "[coverage]\nminimum_percent = 90\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        for (path, settings) in resolved.settings() {
            let Some(effective) = settings.last() else {
                panic!("{path} has no provenance");
            };
            assert_eq!(resolved.explain(path)?.value, effective.value);
        }
        assert_eq!(resolved.explain("coverage.minimum_percent")?.value, "90");
        Ok(())
    }

    #[test]
    fn the_project_registry_is_skipped_not_parsed() -> TestResult {
        let workspace = temp_dir("foreign");
        write(
            &workspace,
            "workspace.toml",
            "[workspace]\nname = \"replen\"\n",
        )?;
        // A registry entry carries keys this schema has never heard of. If the
        // file were read as settings, `project` would be an unknown key and the
        // whole resolve would fail.
        write(
            &workspace,
            "projects.toml",
            "version = \"1.0\"\n\n[[project]]\nid = \"replen\"\nname = \"replen\"\nroot = \".\"\n\
             languages = [\"rust\"]\n",
        )?;

        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        assert_eq!(resolved.config().workspace.name, "replen");
        assert!(
            resolved
                .settings()
                .keys()
                .all(|key| !key.starts_with("project")),
            "the registry's keys are not settings: {:?}",
            resolved.settings().keys().collect::<Vec<_>>()
        );
        // The file it skipped is not claimed as a consulted layer either, so a
        // reader of `consulted` cannot be told this crate read it.
        assert!(
            resolved
                .consulted()
                .iter()
                .all(|origin| !origin.to_string().contains("projects.toml")),
            "unexpected: {:?}",
            resolved.consulted()
        );
        Ok(())
    }

    #[test]
    fn a_typo_in_a_settings_table_is_still_refused_beside_the_registry() -> TestResult {
        // The relaxation is a whole file, never a key: sitting next to the
        // registry does not make a mistyped setting acceptable.
        let workspace = temp_dir("foreign-typo");
        write(&workspace, "projects.toml", "version = \"1.0\"\n")?;
        write(
            &workspace,
            "workspace.toml",
            "[workspace]\nname = \"replen\"\nnmae = \"a typo\"\n",
        )?;

        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a mistyped setting must still fail");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("workspace.toml"), "{rendered}");
        assert!(rendered.contains("workspace.nmae"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_file_merely_named_like_the_registry_is_still_settings() -> TestResult {
        // The skip is an exact file name. A near miss is read, and refused for
        // the same reasons any settings file would be, so a typo in the file
        // name cannot silence a table.
        let workspace = temp_dir("near-miss");
        write(
            &workspace,
            "project.toml",
            "[workspace]\nname = \"replen\"\nnmae = \"a typo\"\n",
        )?;

        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a near-miss file name must still be read as settings");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("project.toml"), "{rendered}");
        assert!(rendered.contains("workspace.nmae"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_credentials_file_in_the_global_layer_is_not_a_setting() -> TestResult {
        // A stored credential is the one file whose whole purpose is a value
        // that must not be read by this crate. Before this rule, a machine with
        // `replen auth set` on it failed every `config explain` with an unknown
        // key, because the credentials table was parsed as settings.
        let global = temp_dir("global-credentials");
        write(
            &global,
            "credentials.toml",
            "[openai]\nkey = \"sk-not-a-setting\"\n",
        )?;
        let resolved = resolve(&Layers::new().with_global(global.path()))?;
        assert!(
            resolved
                .consulted()
                .iter()
                .all(|origin| !origin.to_string().contains("credentials.toml")),
            "the credentials file was read: {:?}",
            resolved.consulted()
        );
        assert_eq!(resolved.config().git.history, History::Merge);
        Ok(())
    }

    #[test]
    fn the_registry_is_skipped_in_every_layer() -> TestResult {
        // The home directory can itself be a workspace, and then ~/.replen
        // is both the global layer and the workspace layer. The project
        // registry seeded there belongs to replen-workspace, so it is
        // skipped in the global layer as well as the workspace layer; a
        // near-miss file name is still read and refused for its unknown key.
        let global = temp_dir("foreign-global");
        std::fs::create_dir_all(global.path())?;
        write(
            &global,
            "projects.toml",
            "version = \"1.0\"\n\n[[project]]\nid = \"home\"\nname = \"home\"\nroot = \".\"\nlanguages = [\"text\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_global(global.path()))?;
        assert!(
            resolved
                .consulted()
                .iter()
                .all(|origin| !origin.to_string().contains("projects.toml")),
            "the registry was read as settings: {:?}",
            resolved.consulted()
        );

        let typo = temp_dir("foreign-global-typo");
        std::fs::create_dir_all(typo.path())?;
        write(&typo, "project.toml", "[workspace]\nnmae = 1\n")?;
        let Err(error) = resolve(&Layers::new().with_global(typo.path())) else {
            panic!("a near-miss settings file must still be read");
        };
        assert!(error.to_string().contains("workspace.nmae"), "{error}");
        Ok(())
    }

    #[test]
    fn a_model_price_resolves_and_explain_names_the_workspace_layer() -> TestResult {
        // The price is a billing fact in the catalogue, and a workspace layer
        // that sets it is the layer `explain` must name. Nothing here is a
        // constant in the resolver: the value comes from the file.
        let workspace = temp_dir("model-price");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             model = \"flash\"\n\
             context = 200000\n\
             [routing.models.flash.price]\n\
             input = 3000000\n\
             cache_read = 300000\n\
             cache_write = 3750000\n\
             output = 15000000\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;

        let price = resolved
            .config()
            .routing
            .models
            .get("flash")
            .and_then(|model| model.price)
            .ok_or("the workspace price did not resolve")?;
        assert_eq!(
            price,
            ModelPrice {
                input: 3_000_000,
                cache_read: 300_000,
                cache_write: 3_750_000,
                output: 15_000_000,
            }
        );

        let explanation = resolved.explain("routing.models.flash.price.input")?;
        assert_eq!(explanation.value, "3000000");
        assert_eq!(
            explanation.layer,
            Origin::file(workspace.join("routing.toml"))
        );
        Ok(())
    }

    #[test]
    fn a_model_effort_list_resolves_and_explain_carries_it() -> TestResult {
        // The operator spells the levels; resolution carries them into the
        // catalogue and 'explain' carries them to readers with the
        // workspace layer named, exactly as 'price' does above.
        let workspace = temp_dir("model-effort");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             model = \"flash\"\n\
             efforts = [\"low\", \"high\", \"max\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let route = resolved
            .config()
            .routing
            .models
            .get("flash")
            .ok_or("the workspace model did not resolve")?;
        assert_eq!(
            route.efforts,
            Some(vec!["low".to_owned(), "high".to_owned(), "max".to_owned()])
        );
        let explanation = resolved.explain("routing.models.flash.efforts")?;
        assert_eq!(explanation.value, "[low, high, max]");
        assert_eq!(
            explanation.layer,
            Origin::file(workspace.join("routing.toml"))
        );
        let subtree = resolved.explain("routing.models.flash")?;
        assert!(
            subtree.value.contains("efforts = [low, high, max]"),
            "{}",
            subtree.value
        );
        Ok(())
    }

    #[test]
    fn a_model_without_efforts_resolves_offering_none() -> TestResult {
        // Backward compatibility: an entry written before 'efforts' existed
        // resolves byte-for-byte as before, with no levels offered. Absence
        // is the spelling of none; it is not an error.
        let workspace = temp_dir("model-no-effort");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             model = \"flash\"\n\
             context = 200000\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let route = resolved
            .config()
            .routing
            .models
            .get("flash")
            .ok_or("the workspace model did not resolve")?;
        assert_eq!(route.provider.as_deref(), Some("synthetic"));
        assert_eq!(route.model.as_deref(), Some("flash"));
        assert_eq!(route.context, Some(200_000));
        assert_eq!(route.efforts, None);
        assert!(resolved.explain("routing.models.flash.efforts").is_err());
        Ok(())
    }

    #[test]
    fn an_empty_effort_list_is_refused_naming_the_model() -> TestResult {
        // 'efforts = []' is refused, not read as none: absence already
        // spells none, so an empty list is an accident (a truncated edit)
        // and the refusal names the model so the operator can find it.
        let workspace = temp_dir("model-empty-effort");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             efforts = []\n",
        )?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("an empty efforts list must be refused");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("flash"), "{rendered}");
        assert!(rendered.contains("efforts"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_blank_effort_entry_is_refused_naming_the_model() -> TestResult {
        let workspace = temp_dir("model-blank-effort");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             efforts = [\"low\", \"\"]\n",
        )?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a blank effort entry must be refused");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("flash"), "{rendered}");
        assert!(rendered.contains("blank"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_duplicate_effort_entry_is_refused_naming_the_model() -> TestResult {
        let workspace = temp_dir("model-dup-effort");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             efforts = [\"low\", \"high\", \"low\"]\n",
        )?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("a duplicate effort entry must be refused");
        };
        let rendered = error.to_string();
        assert!(rendered.contains("flash"), "{rendered}");
        assert!(rendered.contains("more than once"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_nested_workspace_canonical_permissions_header_is_not_a_child_refusal() -> TestResult {
        let workspace = temp_dir("child-permissions-canonical-header");
        let root = workspace.path();
        let nested = root.join("components").join("base").join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&nested)?;
        write(&nested, "permissions.toml", "schema_version = 1\n")?;
        write(
            &nested,
            "config.toml",
            "schema_version = 1\n[workspace]\nname = \"base\"\n",
        )?;
        let layers = child_permission_layers(root)?;
        assert!(
            layers.is_empty(),
            "a nested workspace with a canonical permissions header contributes no child rules: {layers:?}"
        );
        Ok(())
    }

    #[test]
    fn child_permission_layers_are_discovered_sorted_and_skip_internal_trees() -> TestResult {
        let workspace = temp_dir("child-permissions");
        let root = workspace.path();
        let put = |dir: &Path, text: &str| -> TestResult {
            std::fs::create_dir_all(dir)?;
            write(dir, "permissions.toml", text)
        };
        put(
            &root.join("pkg").join(WORKSPACE_MARKER),
            "[permissions]\nallow = [\"fs.write:src/**\"]\n",
        )?;
        put(
            &root.join("pkg").join("sub").join(WORKSPACE_MARKER),
            "[permissions]\ndeny = [\"fs.delete:**\"]\n",
        )?;
        put(
            &root.join(".git").join(WORKSPACE_MARKER),
            "[permissions]\nallow = [\"fs.write:**\"]\n",
        )?;
        put(
            &root.join("target").join(WORKSPACE_MARKER),
            "[permissions]\nallow = [\"fs.write:**\"]\n",
        )?;
        let layers = child_permission_layers(root)?;
        let directories: Vec<&str> = layers
            .iter()
            .map(|layer| layer.directory.as_str())
            .collect();
        assert_eq!(directories, vec!["pkg", "pkg/sub"]);
        assert_eq!(
            layers[0].permissions.allow.as_deref(),
            Some(&["fs.write:src/**".to_owned()][..])
        );

        let outside = temp_dir("child-permissions-outside");
        put(
            &outside.path().join(WORKSPACE_MARKER),
            "[permissions]\nallow = [\"fs.write:**\"]\n",
        )?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.join("linked"))?;
        let linked = child_permission_layers(root)?;
        assert!(
            linked.iter().all(|layer| layer.directory != "linked"),
            "a symlinked child is skipped: {linked:?}"
        );
        put(
            &root.join("bad").join(WORKSPACE_MARKER),
            "[workspace]\nname = \"nope\"\n",
        )?;
        let error = child_permission_layers(root)
            .err()
            .ok_or("bad child accepted")?;
        let rendered = error.to_string();
        assert!(rendered.contains("bad"), "names the file: {rendered}");
        assert!(
            rendered.contains("permissions"),
            "names the limit: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_effort_key_inside_a_model_entry_is_refused() -> TestResult {
        // 'deny_unknown_fields' stays absolute inside a model entry: a
        // misspelt 'effort' is a refusal, not a silently-unoffered level.
        let workspace = temp_dir("model-effort-typo");
        write(
            &workspace,
            "routing.toml",
            "[routing.models.flash]\n\
             provider = \"synthetic\"\n\
             effort = [\"low\"]\n",
        )?;
        let Err(error) = resolve(&Layers::new().with_workspace(workspace.path())) else {
            panic!("an unknown key inside a model entry must be refused");
        };
        assert!(error.to_string().contains("effort"), "{error}");
        Ok(())
    }

    #[test]
    fn config_refuses_secret_values_and_embedded_credentials() -> TestResult {
        let workspace = temp_dir("config-no-secrets");
        let token = format!("sk-{}", "a".repeat(24));
        let workspace_text = format!(
            "[providers.catalog.groq]\nkind = \"openai\"\nbase_url = \"https://user:pass@api.example/v1\"\ncredential = \"{token}\"\n"
        );
        write(&workspace, "config.toml", &workspace_text)?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("a secret value must be refused")?;
        let rendered = error.to_string();
        assert!(
            !rendered.contains(&token),
            "the refusal must withhold the secret: {rendered}"
        );

        write(
            &workspace,
            "config.toml",
            "[providers.catalog.groq]\nkind = \"openai\"\nbase_url = \"https://api.example/v1?token=abc\"\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("a credential in a URL query must be refused")?;
        assert!(
            error.to_string().contains("looks like a credential"),
            "{error}"
        );

        write(
            &workspace,
            "config.toml",
            "[providers.catalog.groq]\nkind = \"openai\"\nbase_url = \"http://api.example/v1\"\ncredential = \"GROQ_API_KEY\"\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("cleartext http with a credential must be refused")?;
        assert!(error.to_string().contains("cleartext http"), "{error}");
        Ok(())
    }

    #[test]
    fn config_accepts_credential_references_and_refuses_mcp_values() -> TestResult {
        let workspace = temp_dir("config-credential-refs");
        write(
            &workspace,
            "config.toml",
            "[providers.catalog.groq]\nkind = \"openai\"\nbase_url = \"https://api.groq.test/v1\"\ncredential = \"GROQ_API_KEY\"\n\n\
             [providers.catalog.synthetic]\nkind = \"openai\"\nbase_url = \"https://api.synthetic.test/v1\"\ncredential = \"provider.synthetic\"\n\n\
             [mcp.servers.docs]\ntransport = \"http\"\nurl = \"https://docs.example/mcp\"\ncredential = \"mcp.docs\"\nenv = [\"HOME\"]\n",
        )?;
        let resolved = resolve(&Layers::new().with_workspace(workspace.path()))?;
        let groq = resolved
            .config()
            .providers
            .catalog
            .get("groq")
            .ok_or("groq entry missing")?;
        assert_eq!(groq.credential.as_deref(), Some("GROQ_API_KEY"));

        write(
            &workspace,
            "config.toml",
            "[mcp.servers.notes]\ntransport = \"stdio\"\ncommand = \"notes\"\nenv = [\"TOKEN=secret\"]\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("an env value must be refused")?;
        assert!(
            error.to_string().contains("environment variable name"),
            "{error}"
        );

        write(
            &workspace,
            "config.toml",
            "[mcp.servers.docs]\ntransport = \"http\"\nurl = \"https://docs.example/mcp\"\ncredential = \"sk-live-secret\"\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("a token as credential must be refused")?;
        assert!(error.to_string().contains("broker key"), "{error}");

        write(
            &workspace,
            "config.toml",
            "[mcp.servers.docs]\ntransport = \"http\"\nurl = \"http://docs.example/mcp\"\ncredential = \"mcp.docs\"\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("http with credential must be refused")?;
        assert!(error.to_string().contains("cleartext http"), "{error}");
        Ok(())
    }

    #[test]
    fn a_secret_shape_in_an_open_value_is_refused_without_echoing_it() -> TestResult {
        let workspace = temp_dir("config-secret-shape");
        let token = format!("ghp_{}", "b".repeat(36));
        write(
            &workspace,
            "config.toml",
            &format!(
                "[mcp.servers.notes]\ntransport = \"stdio\"\ncommand = \"notes\"\nargs = [\"{token}\"]\n"
            ),
        )?;
        let error = resolve(&Layers::new().with_workspace(workspace.path()))
            .err()
            .ok_or("a secret-shaped argument must be refused")?;
        let rendered = error.to_string();
        assert!(rendered.contains("secret"), "{rendered}");
        assert!(
            !rendered.contains(&token),
            "the refusal must withhold the token"
        );
        Ok(())
    }

    #[test]
    fn credentials_and_trust_files_are_foreign_in_every_layer() -> TestResult {
        let workspace = temp_dir("foreign-every-layer");
        let ancestor = workspace.path().join("parent").join(WORKSPACE_MARKER);
        let workspace_layer = workspace.path().join(WORKSPACE_MARKER);
        for directory in [&ancestor, &workspace_layer] {
            std::fs::create_dir_all(directory)?;
            write(
                directory,
                "credentials.toml",
                "[openai]\nkey = \"not-a-setting\"\n",
            )?;
            write(directory, "trust.toml", "[workspace.\"/x\"]\n")?;
        }
        let layers = Layers::new()
            .with_ancestors([ancestor])
            .with_workspace(&workspace_layer);
        let resolved = resolve(&layers)?;
        assert_eq!(resolved.config().providers.catalog.len(), 1);
        Ok(())
    }
    /// Write a managed policy directory with read-only-friendly modes.
    fn managed_dir(
        name: &str,
        files: &[(&str, &str)],
    ) -> Result<TempDir, Box<dyn std::error::Error>> {
        let dir = TempDir::new(name)?;
        for (file, text) in files {
            std::fs::write(dir.path().join(file), text)?;
        }
        Ok(dir)
    }

    fn managed_layers(workspace: &Path, managed: &Path, flags: &[(&str, &str)]) -> Layers {
        let mut layers = Layers::new()
            .with_workspace(workspace.join(WORKSPACE_MARKER))
            .with_managed(managed);
        for (key, value) in flags {
            layers.set(*key, *value);
        }
        layers
    }

    #[test]
    fn managed_policy_precedence_cannot_be_widened_by_project_or_session() -> TestResult {
        let root = temp_dir("managed-precedence");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(workspace.join(WORKSPACE_MARKER).join("projects").join("p"))?;
        write(
            &workspace.join(WORKSPACE_MARKER),
            "config.toml",
            "[git]\nhistory = \"merge\"\n\n[providers]\nnetwork = \"on\"\n",
        )?;
        write(
            &workspace.join(WORKSPACE_MARKER).join("projects").join("p"),
            "config.toml",
            "[git]\nhistory = \"rebase\"\n",
        )?;
        let managed = managed_dir(
            "managed-precedence-policy",
            &[(
                "config.toml",
                "[git]\nhistory = \"squash\"\n\n[providers]\nnetwork = \"off\"\n\n[managed]\nallowed_providers = [\"approved\"]\nallowed_models = [\"m1\"]\nallow_bypass = false\nallow_auto_build = false\nrequire_sandbox = true\nrequire_audit = true\nallow_telemetry = false\n",
            )],
        )?;
        let mut layers = Layers::new()
            .with_workspace(workspace.join(WORKSPACE_MARKER))
            .with_project(workspace.join(WORKSPACE_MARKER).join("projects").join("p"))
            .with_managed(managed.path());
        layers.set("git.history", "merge");
        layers.set("providers.network", "on");
        let resolved = resolve(&layers)?;
        assert_managed_precedence(&resolved, managed.path())?;
        Ok(())
    }

    /// Assert that the managed policy wins and cannot be widened.
    fn assert_managed_precedence(resolved: &Resolved, managed: &Path) -> TestResult {
        let explanation = resolved.explain("git.history")?;
        assert_eq!(explanation.value, "squash");
        assert!(
            matches!(explanation.layer, Origin::Managed(_)),
            "{:?}",
            explanation.layer
        );
        assert!(
            explanation.render().contains("managed policy"),
            "config explain names the managed source: {}",
            explanation.render()
        );
        assert!(
            explanation
                .alternatives
                .iter()
                .any(|s| !s.layer.is_managed()),
            "lower layers remain recorded as overridden"
        );
        assert_eq!(resolved.config().git.history, History::Squash);
        assert_eq!(
            resolved.config().providers.network,
            crate::replen_config::Network::Off
        );
        let policy = &resolved.config().managed;
        assert!(policy.allows_provider("approved"));
        assert!(!policy.allows_provider("other"));
        assert!(policy.allows_model("m1"));
        assert!(!policy.allows_model("m2"));
        assert!(!policy.allow_bypass);
        assert!(!policy.optional.allow_auto_build);
        assert!(policy.require_sandbox);
        assert!(policy.require_audit);
        assert!(!policy.optional.allow_telemetry);
        assert_eq!(
            resolved.managed_source(),
            Some(managed),
            "explain can name the managed source"
        );
        Ok(())
    }

    #[test]
    fn managed_allowlists_prune_effective_providers_models_tools_plugins_and_mcp() -> TestResult {
        let (root, managed) = managed_allowlist_fixtures()?;
        let workspace = root.path().join("workspace");
        let resolved = resolve(&managed_layers(&workspace, managed.path(), &[]))?;
        let catalog = &resolved.config().providers.catalog;
        assert!(catalog.contains_key("allowed"));
        assert!(!catalog.contains_key("blocked"));
        assert_eq!(
            resolved.config().routing.approved,
            vec![String::from("allowed")]
        );
        assert_eq!(
            resolved.config().routing.models.keys().collect::<Vec<_>>(),
            vec![&String::from("m1")]
        );
        assert_eq!(
            resolved.config().tools.backends.keys().collect::<Vec<_>>(),
            vec![&String::from("search")]
        );
        assert!(
            resolved
                .config()
                .extensions
                .plugins
                .contains_key("allowed-plugin")
        );
        assert!(
            !resolved
                .config()
                .extensions
                .plugins
                .contains_key("blocked-plugin")
        );
        let mcp = resolved.config().managed.allows_mcp_server("allowed-mcp");
        assert!(mcp);
        assert!(!resolved.config().managed.allows_mcp_server("blocked-mcp"));
        assert!(
            resolved
                .config()
                .managed
                .blocks_interceptor("blocked.id", "session_naming")
        );
        assert!(
            resolved
                .config()
                .managed
                .blocks_interceptor("other", "prompt_augmentation")
        );
        assert!(
            !resolved
                .config()
                .managed
                .blocks_interceptor("ok", "session_naming")
        );
        Ok(())
    }

    /// Write the workspace and managed policy fixtures for the allowlist test.
    fn managed_allowlist_fixtures() -> Result<(TempDir, TempDir), Box<dyn std::error::Error>> {
        let root = temp_dir("managed-allowlists");
        let workspace = root.path().join("workspace");
        let marker = workspace.join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&marker)?;
        write(
            &marker,
            "config.toml",
            r#"[providers.catalog.allowed]
kind = "openai"
base_url = "https://allowed.example/v1"
default_model = "m1"

[providers.catalog.blocked]
kind = "openai"
base_url = "https://blocked.example/v1"
default_model = "m2"

[routing]
approved = ["blocked", "allowed"]

[routing.models.m1]
provider = "allowed"
model = "m1"
context = 1000
cost = "low"
languages = ["rust"]
vision = false
max_size = 4

[routing.models.m2]
provider = "blocked"
model = "m2"
context = 1000
cost = "low"
languages = ["rust"]
vision = false
max_size = 4

[tools.backends]
search = "ripgrep"
graph = "native"

[extensions.plugins.allowed-plugin]
enabled = true

[extensions.plugins.blocked-plugin]
enabled = true

[mcp.servers.allowed-mcp]
transport = "stdio"
command = "notes"

[mcp.servers.blocked-mcp]
transport = "stdio"
command = "other"
"#,
        )?;
        let managed = managed_dir(
            "managed-allowlists-policy",
            &[(
                "config.toml",
                r#"[managed]
allowed_providers = ["allowed"]
allowed_models = ["m1"]
allowed_tools = ["search"]
allowed_plugins = ["allowed-plugin"]
allowed_mcp_servers = ["allowed-mcp"]
blocked_interceptors = ["blocked.id", "prompt_augmentation"]
"#,
            )],
        )?;
        Ok((root, managed))
    }

    #[test]
    fn a_non_managed_layer_writing_managed_is_refused() -> TestResult {
        let workspace = temp_dir("managed-unauthorized");
        let marker = workspace.path().join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&marker)?;
        write(
            &marker,
            "config.toml",
            "[managed]\nallowed_providers = []\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(&marker))
            .err()
            .ok_or("workspace managed table must be refused")?;
        let text = error.to_string();
        assert!(
            text.contains("only from the managed policy layer"),
            "{text}"
        );
        assert!(text.contains("config.toml"), "{text}");
        let flags = processed_flag_refusal(&marker, "managed.allow_bypass", "false")?;
        assert!(
            flags.contains("only from the managed policy layer"),
            "{flags}"
        );
        Ok(())
    }

    fn processed_flag_refusal(
        marker: &Path,
        key: &str,
        value: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut layers = Layers::new().with_workspace(marker);
        layers.set(key, value);
        let error = resolve(&layers)
            .err()
            .ok_or("flag managed table must be refused")?;
        Ok(error.to_string())
    }

    #[test]
    fn a_writable_or_symlinked_managed_location_is_refused() -> TestResult {
        let workspace = temp_dir("managed-readonly-workspace");
        let marker = workspace.path().join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&marker)?;
        let managed = managed_dir(
            "managed-readonly",
            &[("config.toml", "[managed]\nallowed_providers = []\n")],
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let file = managed.path().join("config.toml");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666))?;
            let error = resolve(&managed_layers(workspace.path(), managed.path(), &[]))
                .err()
                .ok_or("writable managed file must be refused")?;
            let text = error.to_string();
            assert!(text.contains("group/other writable"), "{text}");
            assert!(text.contains("config.toml"), "{text}");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;

            let link_dir = workspace.path().join("managed-link");
            let real = managed.path().join("real");
            std::fs::create_dir_all(&real)?;
            std::fs::write(real.join("config.toml"), "[managed]\n")?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&real, &link_dir)?;
            let error = resolve(&managed_layers(workspace.path(), &link_dir, &[]))
                .err()
                .ok_or("symlinked managed directory must be refused")?;
            assert!(error.to_string().contains("symlink"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn invalid_managed_policy_fails_closed_with_an_actionable_refusal() -> TestResult {
        let workspace = temp_dir("managed-invalid-workspace");
        let managed = managed_dir(
            "managed-invalid",
            &[(
                "config.toml",
                "[managed]\nallowed_providers = [\"dup\", \"dup\"]\n",
            )],
        )?;
        let error = resolve(&managed_layers(workspace.path(), managed.path(), &[]))
            .err()
            .ok_or("duplicate managed allowlist must fail")?;
        let text = error.to_string();
        assert!(text.contains("managed.allowed_providers"), "{text}");
        assert!(text.contains("duplicate"), "{text}");
        assert!(text.contains("managed policy"), "{text}");
        let managed_bad = managed_dir(
            "managed-invalid-key",
            &[("config.toml", "[managed]\nnot_a_control = true\n")],
        )?;
        let error = resolve(&managed_layers(workspace.path(), managed_bad.path(), &[]))
            .err()
            .ok_or("unknown managed key must fail")?;
        let text = error.to_string();
        assert!(text.contains("not_a_control"), "{text}");
        assert!(text.contains("config.toml"), "{text}");
        Ok(())
    }
    #[test]
    fn a_newer_schema_version_is_refused_per_document() -> TestResult {
        let workspace = temp_dir("schema-per-document");
        let marker = workspace.path().join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&marker)?;
        write(&marker, "config.toml", "schema_version = 99\n")?;
        write(
            &marker,
            "permissions.toml",
            "schema_version = 1\n[permissions]\nmode = \"ask\"\n",
        )?;
        let error = resolve(&Layers::new().with_workspace(&marker))
            .err()
            .ok_or("newer config schema must fail even beside permissions.toml")?;
        let text = error.to_string();
        assert!(text.contains("newer than supported"), "{text}");
        assert!(text.contains("config.toml"), "{text}");
        Ok(())
    }
}
