//! REPL-Tools: session-local typed Python tool packages.
//!
//! A REPL-Tool package is its own extension unit, separate from Skills and
//! REPL-MCP. It owns:
//!
//! - one namespace under `tools.<namespace>` in a session's REPL;
//! - one or more typed callables with a `module:attribute` entry point inside
//!   the package directory;
//! - pinned Python requirements installed into a session overlay; and
//! - a declaration of filesystem/network/subprocess needs (a declaration
//!   intersected with the session profile, never a grant).
//!
//! The manifest is `<root>/.replen/tools/<name>/tool.toml`. Discovery reads
//! the project/workspace layer first, then ancestors, then `~/.replen/tools`;
//! the first package of a name wins and the lower copy is recorded as shadowed.
//! Legacy `.replen/repl-tools` and `$XDG_CONFIG_HOME/replen/repl-tools`
//! roots are still read below the canonical root of their layer for migration.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

/// The manifest file in one tool package directory.
pub const MANIFEST: &str = "tool.toml";

/// The canonical directory under a layer that holds tool packages.
pub const TOOLS_DIR: &str = "tools";

/// Legacy directory name under a layer, read below `tools/` for migration.
pub const LEGACY_TOOLS_DIR: &str = "repl-tools";

/// The longest tool or package description.
pub const DESCRIPTION_MAX_CHARS: usize = 1024;

/// Python keywords and runtime names a tool namespace may not take.
const RESERVED_NAMESPACES: [&str; 8] = [
    "ai",
    "replen",
    "bash",
    "False",
    "None",
    "True",
    "tools",
    "__builtins__",
];

/// Python keywords, kept explicit so no dependency on the Python parser is
/// needed for manifest validation.
const PYTHON_KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// A REPL-Tools manifest failure.
#[derive(Debug)]
pub enum ToolError {
    /// A file could not be read.
    Io {
        /// The path being read.
        path: PathBuf,
        /// The operating system error.
        source: io::Error,
    },
    /// A manifest or package violates a rule.
    Invalid {
        /// The manifest or entry file.
        path: PathBuf,
        /// Why it is invalid.
        reason: String,
    },
}

impl ToolError {
    /// The path the failure names.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Io { path, .. } | Self::Invalid { path, .. } => path,
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Invalid { path, reason } => write!(f, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for ToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Invalid { .. } => None,
        }
    }
}

/// Which discovery scope a package came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// The workspace's `.replen/tools` (or legacy `repl-tools`).
    Project,
    /// An ancestor directory's `.replen/tools` (or legacy `repl-tools`).
    Ancestor,
    /// The user's `~/.replen/tools` (or legacy `repl-tools`).
    User,
    /// The bundled tools directory shipped with the harness, searched last.
    Bundled,
    /// An explicitly added root.
    Custom,
}

impl Scope {
    /// The short label listings use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Ancestor => "ancestor",
            Self::User => "user",
            Self::Bundled => "bundled",
            Self::Custom => "custom",
        }
    }
}

/// Where a package was discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    scope: Scope,
    root: PathBuf,
}

impl Source {
    /// The scope.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The root the package was found under.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A short label for listings, using the actual root directory name.
    #[must_use]
    pub fn label(&self) -> String {
        let directory = self
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(TOOLS_DIR);
        format!("{}/{directory}", self.scope.label())
    }
}

/// One declared filesystem grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesystemGrant {
    access: Access,
    path: String,
}

/// Whether a filesystem declaration reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read only.
    Read,
    /// Read and write.
    Write,
}

impl Access {
    /// The manifest spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

impl FilesystemGrant {
    /// The access half.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// The workspace-relative path or glob.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for FilesystemGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.access.as_str(), self.path)
    }
}

/// What a tool package declares it needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions {
    filesystem: Vec<FilesystemGrant>,
    network: bool,
    subprocess: bool,
}

impl Permissions {
    /// The declared filesystem grants.
    #[must_use]
    pub fn filesystem(&self) -> &[FilesystemGrant] {
        &self.filesystem
    }

    /// Whether network access is declared.
    #[must_use]
    pub const fn network(&self) -> bool {
        self.network
    }

    /// Whether subprocess execution is declared.
    #[must_use]
    pub const fn subprocess(&self) -> bool {
        self.subprocess
    }

    /// Whether nothing is declared.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.filesystem.is_empty() && !self.network && !self.subprocess
    }
}

/// A `module:attribute` entry point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    module: String,
    attribute: String,
}

impl Entry {
    /// Parse a `module:attribute` entry.
    ///
    /// # Errors
    ///
    /// Returns a reason when the module or attribute is not a Python name.
    pub fn parse(text: &str) -> Result<Self, String> {
        let Some((module, attribute)) = text.split_once(':') else {
            return Err(format!(
                "`{text}` is not a tool entry; use `module:attribute`, as in `git_review:review_range`"
            ));
        };
        if !module.split('.').all(is_identifier) {
            return Err(format!("`{module}` is not a dotted Python module name"));
        }
        if !is_identifier(attribute) {
            return Err(format!("`{attribute}` is not a Python attribute name"));
        }
        Ok(Self {
            module: module.to_owned(),
            attribute: attribute.to_owned(),
        })
    }

    /// The module, dotted relative to the package directory.
    #[must_use]
    pub fn module(&self) -> &str {
        &self.module
    }

    /// The callable attribute.
    #[must_use]
    pub fn attribute(&self) -> &str {
        &self.attribute
    }

    /// Resolve the module to a `.py` file or package inside `directory`.
    ///
    /// # Errors
    ///
    /// Returns a reason when no file exists or the resolved file escapes the
    /// package directory after symlink resolution.
    pub fn resolve(&self, directory: &Path) -> Result<PathBuf, String> {
        let canonical_root = fs::canonicalize(directory)
            .map_err(|error| format!("cannot resolve package directory: {error}"))?;
        let relative = self.module.replace('.', "/");
        let file = directory.join(format!("{relative}.py"));
        let package = directory.join(&relative).join("__init__.py");
        let candidate = if file.is_file() {
            file
        } else if package.is_file() {
            package
        } else {
            return Err(format!(
                "entry module `{}` does not resolve to `{relative}.py` or `{relative}/__init__.py` inside the package",
                self.module
            ));
        };
        let canonical = fs::canonicalize(&candidate)
            .map_err(|error| format!("cannot resolve entry module: {error}"))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(format!(
                "entry module `{}` resolves outside the package directory",
                self.module
            ));
        }
        Ok(candidate)
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.module, self.attribute)
    }
}

/// One typed tool in a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    name: String,
    entry: Entry,
    description: String,
    deny_bash: Vec<Vec<String>>,
}

impl Tool {
    /// The tool name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The callable entry.
    #[must_use]
    pub const fn entry(&self) -> &Entry {
        &self.entry
    }

    /// One-line description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Argv prefixes that should call this Python tool instead of a shell.
    #[must_use]
    pub fn deny_bash(&self) -> &[Vec<String>] {
        &self.deny_bash
    }
}

/// One installed REPL-Tool package.
#[derive(Debug, Clone)]
pub struct Package {
    name: String,
    namespace: String,
    version: String,
    description: String,
    prompt: Option<String>,
    requirements: Vec<String>,
    tools: BTreeMap<String, Tool>,
    gitignore: Vec<String>,
    permissions: Permissions,
    path: PathBuf,
    directory: PathBuf,
    source: Source,
}

impl Package {
    /// The package name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The Python namespace under `tools.`.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The package version.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The package description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The hand-written prompt for this package, falling back to its one-line
    /// description when the manifest carries no `prompt`.
    ///
    /// The text is injected into the compiled request's `repl` section and
    /// exposed to a cell as `tools.<namespace>.__prompt__`.
    #[must_use]
    pub fn prompt(&self) -> &str {
        self.prompt.as_deref().unwrap_or(&self.description)
    }

    /// Whether the manifest carries an authored prompt.
    #[must_use]
    pub const fn has_authored_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// The pinned requirements, as written.
    #[must_use]
    pub fn requirements(&self) -> &[String] {
        &self.requirements
    }

    /// The tools, in declaration order.
    #[must_use]
    pub fn tools(&self) -> Vec<&Tool> {
        self.tools.values().collect()
    }

    /// One tool by name.
    #[must_use]
    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    /// Concrete workspace paths below `.replen` for generated files.
    #[must_use]
    pub fn gitignore(&self) -> &[String] {
        &self.gitignore
    }

    /// The declared permission needs.
    #[must_use]
    pub const fn permissions(&self) -> &Permissions {
        &self.permissions
    }

    /// The manifest path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The package directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The discovery source.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }

    /// The REPL binding for one tool, such as `tools.git_review.review_range`.
    #[must_use]
    pub fn binding(&self, tool: &str) -> String {
        format!("tools.{}.{tool}", self.namespace)
    }

    /// The JSON descriptor the kernel binding reads from `REPLEN_REPL_TOOLS`.
    ///
    /// One object per package: name, namespace, description, the resolved
    /// package directory and every declared tool with its module, attribute and
    /// description. The Python runtime re-validates what it needs, but the
    /// host has already refused a manifest that does not resolve.
    #[must_use]
    pub fn descriptor(&self) -> String {
        let tools: Vec<serde_json::Value> = self
            .tools()
            .into_iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name(),
                    "module": tool.entry().module(),
                    "attribute": tool.entry().attribute(),
                    "description": tool.description(),
                    "deny_bash": tool.deny_bash(),
                })
            })
            .collect();
        let filesystem: Vec<serde_json::Value> = self
            .permissions()
            .filesystem()
            .iter()
            .map(|grant| serde_json::json!({"access": grant.access().as_str(), "path": grant.path()}))
            .collect();
        let value = serde_json::json!({
            "name": self.name(),
            "namespace": self.namespace(),
            "description": self.description(),
            "prompt": self.prompt(),
            "directory": self.directory().display().to_string(),
            "requirements": self.requirements(),
            "gitignore": self.gitignore(),
            "permissions": {
                "filesystem": filesystem,
                "network": self.permissions().network(),
                "subprocess": self.permissions().subprocess(),
            },
            "tools": tools,
        });
        value.to_string()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    package: RawPackage,
    #[serde(default)]
    tools: BTreeMap<String, RawTool>,
    #[serde(default)]
    permissions: RawPermissions,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPackage {
    name: String,
    namespace: Option<String>,
    version: Option<String>,
    description: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    requirements: Vec<String>,
    #[serde(default)]
    gitignore: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTool {
    entry: String,
    description: String,
    #[serde(default)]
    deny_bash: Vec<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPermissions {
    #[serde(default)]
    filesystem: Vec<String>,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    subprocess: bool,
}

/// Parse and validate a manifest at `path`.
///
/// The package directory is the manifest's parent directory.
///
/// # Errors
///
/// Returns a [`ToolError`] naming the manifest and the rule that failed.
pub fn parse_file(path: &Path) -> Result<Package, ToolError> {
    let text = fs::read_to_string(path).map_err(|source| ToolError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    parse_text(
        &text,
        path,
        directory,
        Source {
            scope: Scope::Custom,
            root: directory.to_path_buf(),
        },
    )
}

fn parse_text(
    text: &str,
    path: &Path,
    directory: &Path,
    source: Source,
) -> Result<Package, ToolError> {
    let invalid = |reason: String| ToolError::Invalid {
        path: path.to_path_buf(),
        reason,
    };
    let raw: RawManifest =
        toml::from_str(text).map_err(|error| invalid(format!("invalid manifest: {error}")))?;
    let package = raw.package;
    validate_slug(&package.name).map_err(&invalid)?;
    let directory_name = directory
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    if package.name != directory_name {
        return Err(invalid(format!(
            "package name `{}` does not match its directory `{directory_name}`",
            package.name
        )));
    }
    validate_declarations(&raw.tools, &package).map_err(&invalid)?;
    let namespace = package
        .namespace
        .unwrap_or_else(|| package.name.replace('-', "_"));
    validate_namespace(&namespace).map_err(&invalid)?;
    let version = package.version.unwrap_or_else(|| "0.1.0".to_owned());
    validate_version(&version).map_err(&invalid)?;
    let description = package.description;
    if description.trim().is_empty() {
        return Err(invalid("package description must not be empty".to_owned()));
    }
    if description.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(invalid(format!(
            "package description is longer than {DESCRIPTION_MAX_CHARS} characters"
        )));
    }
    validate_prompt(package.prompt.as_deref()).map_err(&invalid)?;
    for requirement in &package.requirements {
        validate_requirement(requirement).map_err(&invalid)?;
    }
    if raw.tools.is_empty() {
        return Err(invalid(
            "a REPL-Tool package must declare at least one [tools.<name>] table".to_owned(),
        ));
    }
    let mut tools = BTreeMap::new();
    for (name, raw_tool) in raw.tools {
        if !is_identifier(&name) || name.starts_with('_') {
            return Err(invalid(format!(
                "tool name `{name}` must be a public Python identifier"
            )));
        }
        let entry = Entry::parse(&raw_tool.entry).map_err(&invalid)?;
        entry
            .resolve(directory)
            .map_err(|reason| invalid(format!("tool `{name}`: {reason}")))?;
        if raw_tool.description.trim().is_empty() {
            return Err(invalid(format!(
                "tool `{name}` needs a non-empty description"
            )));
        }
        if raw_tool.description.lines().count() > 1 {
            return Err(invalid(format!(
                "tool `{name}` description must be one line"
            )));
        }
        tools.insert(
            name.clone(),
            Tool {
                name,
                entry,
                description: raw_tool.description,
                deny_bash: raw_tool.deny_bash,
            },
        );
    }
    let mut filesystem = Vec::new();
    for grant in raw.permissions.filesystem {
        filesystem.push(parse_grant(&grant).map_err(&invalid)?);
    }
    Ok(Package {
        name: package.name,
        namespace,
        version,
        description,
        prompt: package.prompt,
        requirements: package.requirements,
        tools,
        gitignore: package.gitignore,
        permissions: Permissions {
            filesystem,
            network: raw.permissions.network,
            subprocess: raw.permissions.subprocess,
        },
        path: path.to_path_buf(),
        directory: directory.to_path_buf(),
        source,
    })
}

fn validate_namespace(namespace: &str) -> Result<(), String> {
    if !is_identifier(namespace)
        || PYTHON_KEYWORDS.contains(&namespace)
        || RESERVED_NAMESPACES.contains(&namespace)
    {
        return Err(format!(
            "namespace `{namespace}` must be a free Python identifier"
        ));
    }
    Ok(())
}

fn validate_declarations(
    tools: &BTreeMap<String, RawTool>,
    package: &RawPackage,
) -> Result<(), String> {
    for (name, tool) in tools {
        for command in &tool.deny_bash {
            validate_bash_pattern(command)
                .map_err(|reason| format!("tool `{name}` deny_bash: {reason}"))?;
        }
    }
    for path in &package.gitignore {
        validate_gitignore_path(path)?;
    }
    Ok(())
}

fn validate_bash_pattern(command: &[String]) -> Result<(), String> {
    if command.is_empty() {
        return Err("a command pattern must not be empty".to_owned());
    }
    for token in command {
        if token.is_empty() || token.chars().any(|ch| matches!(ch, '\0' | '\n' | '\r')) {
            return Err("tokens must be non-empty single-line strings".to_owned());
        }
    }
    Ok(())
}

fn validate_gitignore_path(path: &str) -> Result<(), String> {
    let Some(relative) = path.strip_prefix(".replen/") else {
        return Err(format!(
            "gitignore path `{path}` must start with `.replen/`"
        ));
    };
    if relative.is_empty()
        || path
            .chars()
            .any(|ch| matches!(ch, '\0' | '\n' | '\r' | '\\' | '*' | '?' | '[' | ']'))
        || path == ".replen/.gitignore"
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!(
            "gitignore path `{path}` must be a concrete path below .replen"
        ));
    }
    Ok(())
}

fn validate_prompt(prompt: Option<&str>) -> Result<(), String> {
    if prompt.is_some_and(|prompt| prompt.trim().is_empty()) {
        return Err("package prompt must not be empty".to_owned());
    }
    Ok(())
}

fn parse_grant(text: &str) -> Result<FilesystemGrant, String> {
    let Some((access, path)) = text.split_once(':') else {
        return Err(format!(
            "filesystem grant `{text}` must be `read:<path>` or `write:<path>`"
        ));
    };
    let access = match access {
        "read" => Access::Read,
        "write" => Access::Write,
        other => {
            return Err(format!(
                "filesystem grant `{text}` has unknown capability `{other}`; use read or write"
            ));
        }
    };
    if path.is_empty() || path.contains('\0') {
        return Err(format!(
            "filesystem grant `{text}` has an empty or NUL path"
        ));
    }
    let candidate = Path::new(path);
    if candidate.is_absolute()
        || candidate.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "filesystem grant `{text}` must stay relative to the workspace"
        ));
    }
    Ok(FilesystemGrant {
        access,
        path: path.to_owned(),
    })
}

fn validate_slug(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("package name must be 1-64 characters".to_owned());
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(format!(
            "package name `{name}` must be kebab-case without repeated hyphens"
        ));
    }
    if let Some(character) = name.chars().find(|character| {
        !(character.is_ascii_lowercase() || character.is_ascii_digit() || *character == '-')
    }) {
        return Err(format!(
            "package name `{name}` contains `{character}`; use lowercase letters, digits and hyphens"
        ));
    }
    Ok(())
}

fn validate_version(version: &str) -> Result<(), String> {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || part.parse::<u64>().is_err())
    {
        return Err(format!(
            "version `{version}` must be major.minor.patch with an optional -pre/+build suffix"
        ));
    }
    Ok(())
}

fn validate_requirement(requirement: &str) -> Result<(), String> {
    let Some((name, version)) = requirement.split_once("==") else {
        return Err(format!(
            "requirement `{requirement}` must be pinned as `distribution==version`"
        ));
    };
    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
        || version.is_empty()
        || version.chars().any(|character| {
            character.is_whitespace()
                || matches!(character, '<' | '>' | '=' | '~' | '*' | ',' | ';')
        })
        || !version.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        })
    {
        return Err(format!(
            "requirement `{requirement}` must be a pinned `distribution==version`"
        ));
    }
    Ok(())
}

/// Whether `text` is a Python identifier and not a keyword.
#[must_use]
pub fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first == '_' || first.is_ascii_alphabetic()) {
        return false;
    }
    if !characters.all(|character| character == '_' || character.is_ascii_alphanumeric()) {
        return false;
    }
    !PYTHON_KEYWORDS.contains(&text)
}

/// The roots one discovery reads.
#[derive(Debug, Clone)]
pub struct Discovery {
    roots: Vec<(Scope, PathBuf)>,
}

impl Discovery {
    /// An empty discovery.
    #[must_use]
    pub const fn new() -> Self {
        Self { roots: Vec::new() }
    }

    /// Workspace, ancestor and global roots, with home and config home explicit.
    #[must_use]
    pub fn for_workspace_in(root: &Path, home: Option<&Path>, xdg_config: Option<&Path>) -> Self {
        let mut discovery = Self::new();
        for layer in crate::replen_core::extension_layers(root, home, xdg_config) {
            let scope = match layer.kind {
                crate::replen_core::ExtensionLayerKind::Workspace => Scope::Project,
                crate::replen_core::ExtensionLayerKind::Ancestor => Scope::Ancestor,
                crate::replen_core::ExtensionLayerKind::Global
                | crate::replen_core::ExtensionLayerKind::LegacyGlobal => Scope::User,
            };
            discovery
                .roots
                .push((scope, layer.directory.join(TOOLS_DIR)));
            discovery
                .roots
                .push((scope, layer.directory.join(LEGACY_TOOLS_DIR)));
        }
        discovery
    }

    /// The roots with the process environment, plus the bundled root when
    /// `REPLEN_BUNDLED_TOOLS` names one or the repository's development
    /// `extensions/repl-tools` directory exists. Bundled is searched last.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let mut discovery = Self::for_workspace_in(root, home.as_deref(), xdg.as_deref());
        if let Some(bundled) = bundled_root()
            && bundled.is_dir()
        {
            discovery.roots.push((Scope::Bundled, bundled));
        }
        discovery
    }

    /// Add an explicit root.
    #[must_use]
    pub fn with_root(mut self, scope: Scope, path: impl Into<PathBuf>) -> Self {
        self.roots.push((scope, path.into()));
        self
    }

    /// The roots in precedence order.
    #[must_use]
    pub fn roots(&self) -> Vec<(Scope, &Path)> {
        self.roots
            .iter()
            .map(|(scope, path)| (*scope, path.as_path()))
            .collect()
    }
}

impl Default for Discovery {
    fn default() -> Self {
        Self::new()
    }
}

/// The bundled REPL-Tools root: an explicit environment override, otherwise
/// the installed prefix (`<prefix>/lib/replen/repl-tools`), otherwise the
/// repository's `extensions/repl-tools` in development builds.
fn bundled_root() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("REPLEN_BUNDLED_TOOLS")
        && !value.is_empty()
    {
        return Some(PathBuf::from(value));
    }
    if let Some(installed) = crate::replen_core::installed_library_root() {
        let bundled = installed.join("repl-tools");
        if bundled.is_dir() {
            return Some(bundled);
        }
    }
    let dev = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/replen-repl-tools"
    ))
    .join("../../extensions/repl-tools");
    dev.is_dir().then_some(dev)
}

/// A lower-precedence package shadowed by a higher one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    name: String,
    kept: PathBuf,
    shadowed: PathBuf,
}

impl Shadow {
    /// The package name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The winning manifest.
    #[must_use]
    pub fn kept(&self) -> &Path {
        &self.kept
    }

    /// The shadowed manifest.
    #[must_use]
    pub fn shadowed(&self) -> &Path {
        &self.shadowed
    }
}

/// The installed REPL-Tool packages.
#[derive(Debug, Default)]
pub struct Catalog {
    packages: BTreeMap<String, Package>,
    shadowed: Vec<Shadow>,
    rejected: Vec<ToolError>,
    scanned: Vec<PathBuf>,
}

impl Catalog {
    /// Discover every package under the roots.
    #[must_use]
    pub fn load(discovery: &Discovery) -> Self {
        let mut catalog = Self::default();
        for (scope, root) in &discovery.roots {
            if !root.is_dir() {
                continue;
            }
            catalog.scanned.push(root.clone());
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            let mut directories: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            directories.sort();
            for directory in directories {
                let Some(name) = directory.file_name().map(|name| name.to_string_lossy()) else {
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                let path = directory.join(MANIFEST);
                let source = Source {
                    scope: *scope,
                    root: root.clone(),
                };
                match load_manifest(&path, source) {
                    Ok(package) => {
                        if let Some(kept) = catalog.packages.get(&package.name) {
                            catalog.shadowed.push(Shadow {
                                name: package.name.clone(),
                                kept: kept.path.clone(),
                                shadowed: path,
                            });
                        } else {
                            catalog.packages.insert(package.name.clone(), package);
                        }
                    }
                    Err(error) => catalog.rejected.push(error),
                }
            }
        }
        catalog
    }

    /// Every package, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&Package> {
        self.packages.values().collect()
    }

    /// One package by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Package> {
        self.packages.get(name)
    }

    /// Shadowed lower-precedence manifests.
    #[must_use]
    pub fn shadowed(&self) -> &[Shadow] {
        &self.shadowed
    }

    /// Rejected manifests; one bad package does not poison the catalog.
    #[must_use]
    pub fn rejected(&self) -> &[ToolError] {
        &self.rejected
    }

    /// Roots that existed and were scanned.
    #[must_use]
    pub fn scanned(&self) -> &[PathBuf] {
        &self.scanned
    }

    /// Whether every manifest parsed.
    ///
    /// # Errors
    ///
    /// The JSON array the kernel binding reads from `REPLEN_REPL_TOOLS`.
    ///
    /// One entry per accepted package. Rejected packages are deliberately not
    /// included: a malformed manifest must not hide the healthy ones.
    #[must_use]
    pub fn runtime_descriptor(&self) -> String {
        let packages: Vec<serde_json::Value> = self
            .list()
            .into_iter()
            .map(|package| {
                serde_json::from_str::<serde_json::Value>(&package.descriptor())
                    .unwrap_or(serde_json::Value::Null)
            })
            .collect();
        serde_json::Value::Array(packages).to_string()
    }

    /// Returns the rejections when at least one was recorded.
    ///
    /// # Errors
    ///
    /// Returns the slice of package rejections when any package failed to load.
    pub fn validate(&self) -> Result<(), &[ToolError]> {
        if self.rejected.is_empty() {
            Ok(())
        } else {
            Err(&self.rejected)
        }
    }
}

fn load_manifest(path: &Path, source: Source) -> Result<Package, ToolError> {
    if !path.is_file() {
        return Err(ToolError::Invalid {
            path: path.to_path_buf(),
            reason: format!("package directory has no `{MANIFEST}`"),
        });
    }
    let text = fs::read_to_string(path).map_err(|error| ToolError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    parse_text(&text, path, directory, source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn write(path: &Path, text: &str) -> TestResult {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    const MANIFEST_TEXT: &str = r#"[package]
name = "git-review"
namespace = "git_review"
version = "0.1.0"
description = "Review commit ranges with typed helpers."
requirements = ["click==8.1.7"]
gitignore = [".replen/cache/git-review"]

[tools.review_range]
entry = "git_review:review_range"
description = "Review the commits between two refs."
deny_bash = [["git", "log"], ["git", "show"]]

[permissions]
filesystem = ["read:.", "write:docs/**"]
network = false
subprocess = true
"#;

    fn package(
        root: &Path,
        name: &str,
        manifest: &str,
        module: &str,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let directory = root.join(name);
        write(&directory.join(MANIFEST), manifest)?;
        if !module.is_empty() {
            write(&directory.join("git_review.py"), module)?;
        }
        Ok(directory)
    }

    #[test]
    fn parses_a_complete_package() -> TestResult {
        let dir = TempDir::new("repl-tools-parse")?;
        let package_dir = package(
            dir.path(),
            "git-review",
            MANIFEST_TEXT,
            "def review_range():\n    pass\n",
        )?;
        let parsed = parse_file(&package_dir.join(MANIFEST))?;
        assert_eq!(parsed.name(), "git-review");
        assert_eq!(parsed.namespace(), "git_review");
        assert_eq!(parsed.requirements(), ["click==8.1.7"]);
        assert_eq!(parsed.gitignore(), [".replen/cache/git-review"]);
        let tool = parsed.tool("review_range").ok_or("missing review_range")?;
        assert_eq!(
            tool.deny_bash(),
            [
                vec!["git".to_owned(), "log".to_owned()],
                vec!["git".to_owned(), "show".to_owned()],
            ]
        );
        assert_eq!(
            parsed.binding("review_range"),
            "tools.git_review.review_range"
        );
        assert_eq!(parsed.permissions().filesystem().len(), 2);
        assert_eq!(parsed.permissions().filesystem()[0].to_string(), "read:.");
        assert_eq!(parsed.permissions().filesystem()[1].access(), Access::Write);
        assert!(!parsed.permissions().network());
        assert!(parsed.permissions().subprocess());
        let tool = parsed.tool("review_range").ok_or("tool missing")?;
        assert_eq!(tool.entry().module(), "git_review");
        assert_eq!(parsed.prompt(), parsed.description());
        assert!(!parsed.has_authored_prompt());
        Ok(())
    }

    #[test]
    fn carries_a_hand_written_prompt_into_the_descriptor() -> TestResult {
        let dir = TempDir::new("repl-tools-prompt")?;
        let manifest = MANIFEST_TEXT.replace(
            "requirements = [\"click==8.1.7\"]",
            "prompt = \"\"\"### tools.git_review\nNamespace: tools.git_review\n\"\"\"\nrequirements = [\"click==8.1.7\"]",
        );
        let package_dir = package(
            dir.path(),
            "git-review",
            &manifest,
            "def review_range():\n    pass\n",
        )?;
        let parsed = parse_file(&package_dir.join(MANIFEST))?;
        assert!(parsed.has_authored_prompt());
        assert!(parsed.prompt().starts_with("### tools.git_review"));
        let descriptor: serde_json::Value = serde_json::from_str(&parsed.descriptor())?;
        assert!(
            descriptor["prompt"]
                .as_str()
                .is_some_and(|prompt| prompt.contains("### tools.git_review"))
        );
        Ok(())
    }

    #[test]
    fn bundled_packages_carry_authored_module_prompts() -> TestResult {
        let root = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/replen-repl-tools"
        ))
        .join("../../extensions/repl-tools");
        let discovery = Discovery::new().with_root(Scope::Bundled, root);
        let catalog = Catalog::load(&discovery);
        assert!(
            catalog.rejected().is_empty(),
            "bundled packages were rejected: {:?}",
            catalog.rejected()
        );
        for name in ["git", "todo", "workspace"] {
            let package = catalog
                .get(name)
                .ok_or_else(|| format!("bundled package `{name}` is missing"))?;
            assert!(
                package.has_authored_prompt(),
                "bundled package `{name}` has no authored prompt"
            );
            let heading = format!("### replen.{}\n", package.namespace());
            assert!(
                package.prompt().starts_with(&heading),
                "bundled package `{name}` prompt must start with {heading:?}"
            );
            let tokens: usize = package
                .prompt()
                .lines()
                .map(|line| (line.len() + 1).div_ceil(4))
                .sum();
            assert!(
                tokens <= 1_000,
                "bundled package `{name}` prompt is {tokens} tokens, over 1000"
            );
            for tool in package.tools() {
                assert!(
                    package.prompt().contains(tool.name()),
                    "bundled package `{name}` prompt does not name tool `{}`",
                    tool.name()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn derives_namespace_and_rejects_unknown_keys() -> TestResult {
        let dir = TempDir::new("repl-tools-derive")?;
        let derived = r#"[package]
name = "git-review"
description = "Derived namespace."

[tools.review_range]
entry = "git_review:review_range"
description = "Review."
"#;
        let package_dir = package(dir.path(), "git-review", derived, "pass\n")?;
        assert_eq!(
            parse_file(&package_dir.join(MANIFEST))?.namespace(),
            "git_review"
        );

        let unknown = format!("{derived}\nextra = true\n");
        let bad_root = dir.path().join("bad-root");
        let bad_manifest = unknown.replace("name = \"git-review\"", "name = \"bad\"");
        let bad_dir = package(&bad_root, "bad", &bad_manifest, "pass\n")?;
        let Some(error) = parse_file(&bad_dir.join(MANIFEST)).err() else {
            return Err("unknown key was accepted".into());
        };
        assert!(error.to_string().contains("unknown field"), "{error}");
        Ok(())
    }

    #[test]
    fn validates_requirements_entries_and_permissions() -> TestResult {
        let dir = TempDir::new("repl-tools-rules")?;
        let cases = [
            (
                "unpinned",
                MANIFEST_TEXT.replace("click==8.1.7", "click>=8"),
                "pinned",
            ),
            (
                "missing-module",
                MANIFEST_TEXT.replace("git_review:review_range", "git_review.missing:review_range"),
                "does not resolve",
            ),
            (
                "escape",
                MANIFEST_TEXT.replace("read:.", "read:/etc"),
                "relative to the workspace",
            ),
            (
                "bad-access",
                MANIFEST_TEXT.replace("write:docs/**", "exec:docs/**"),
                "unknown capability",
            ),
            (
                "empty-deny-command",
                MANIFEST_TEXT.replace("[[\"git\", \"log\"]", "[[]"),
                "must not be empty",
            ),
            (
                "escaping-gitignore",
                MANIFEST_TEXT.replace(".replen/cache/git-review", ".replen/../outside"),
                "concrete path",
            ),
            (
                "empty-tools",
                MANIFEST_TEXT.replace(
                    "[tools.review_range]\nentry = \"git_review:review_range\"\ndescription = \"Review the commits between two refs.\"\ndeny_bash = [[\"git\", \"log\"], [\"git\", \"show\"]]\n",
                    "",
                ),
                "at least one",
            ),
        ];
        for (index, (label, manifest, needle)) in cases.iter().enumerate() {
            let root = dir.path().join(format!("case-{index}"));
            let package_dir = package(&root, "git-review", manifest, "pass\n")?;
            let Some(error) = parse_file(&package_dir.join(MANIFEST)).err() else {
                return Err(format!("{label} was accepted").into());
            };
            assert!(error.to_string().contains(needle), "{label}: {error}");
        }
        Ok(())
    }

    #[test]
    fn discovers_precedence_shadowing_and_isolates_errors() -> TestResult {
        let dir = TempDir::new("repl-tools-discovery")?;
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        let project = root.join(".replen/tools");
        let user = home.join(".replen/tools");
        package(&project, "git-review", MANIFEST_TEXT, "pass\n")?;
        package(&user, "git-review", MANIFEST_TEXT, "pass\n")?;
        write(
            &project.join("broken/tool.toml"),
            "[package]\nname = \"broken\"\n",
        )?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, Some(&home), None));
        let found = catalog.get("git-review").ok_or("git-review missing")?;
        assert_eq!(found.source().scope(), Scope::Project);
        assert_eq!(catalog.shadowed().len(), 1);
        assert_eq!(catalog.rejected().len(), 1);
        assert!(catalog.validate().is_err());
        Ok(())
    }

    #[test]
    fn bundled_root_is_lowest_precedence_and_shadows() -> TestResult {
        let dir = TempDir::new("repl-tools-bundled")?;
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        let user = home.join(".replen/tools");
        let bundled = dir.path().join("bundled/repl-tools");
        package(&user, "git-review", MANIFEST_TEXT, "pass\n")?;
        package(&bundled, "git-review", MANIFEST_TEXT, "pass\n")?;
        package(
            &bundled,
            "only-bundled",
            &MANIFEST_TEXT.replace("git-review", "only-bundled"),
            "pass\n",
        )?;
        let catalog = Catalog::load(
            &Discovery::for_workspace_in(&root, Some(&home), None)
                .with_root(Scope::Bundled, &bundled),
        );
        let found = catalog.get("git-review").ok_or("git-review missing")?;
        assert_eq!(found.source().scope(), Scope::User);
        assert_eq!(found.source().label(), "user/tools");
        let only = catalog.get("only-bundled").ok_or("only-bundled missing")?;
        assert_eq!(only.source().scope(), Scope::Bundled);
        assert_eq!(only.source().label(), "bundled/repl-tools");
        assert_eq!(catalog.shadowed().len(), 1);
        assert!(
            catalog.shadowed()[0]
                .shadowed()
                .ends_with("git-review/tool.toml")
        );
        Ok(())
    }

    #[test]
    fn ancestor_layers_shadow_farther_and_global_roots() -> TestResult {
        let dir = TempDir::new("repl-tools-ancestors")?;
        let outer = dir.path().join("outer");
        let inner = outer.join("inner");
        let root = inner.join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".replen");
        package(
            &root.join(".replen/tools"),
            "git-review",
            MANIFEST_TEXT,
            "pass\n",
        )?;
        package(
            &inner.join(".replen/tools"),
            "git-review",
            MANIFEST_TEXT,
            "pass\n",
        )?;
        package(
            &outer.join(".replen/tools"),
            "git-review",
            MANIFEST_TEXT,
            "pass\n",
        )?;
        package(
            &home.join(".replen/tools"),
            "git-review",
            MANIFEST_TEXT,
            "pass\n",
        )?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        let found = catalog.get("git-review").ok_or("git-review missing")?;
        assert_eq!(found.source().scope(), Scope::Project);
        assert!(
            catalog
                .shadowed()
                .iter()
                .any(|shadow| shadow.shadowed().starts_with(inner.join(".replen"))),
            "nearest parent must be the first shadowed copy: {:?}",
            catalog.shadowed()
        );
        assert!(
            catalog
                .shadowed()
                .iter()
                .any(|shadow| shadow.shadowed().starts_with(outer.join(".replen")))
        );
        assert!(
            catalog
                .shadowed()
                .iter()
                .any(|shadow| shadow.shadowed().starts_with(home.join(".replen")))
        );
        let discovery = Discovery::for_workspace_in(&root, Some(&home), Some(&xdg));
        let roots = discovery.roots();
        assert_eq!(roots[0].0, Scope::Project);
        assert_eq!(roots[2].0, Scope::Ancestor);
        assert!(roots.iter().any(|(scope, _)| *scope == Scope::User));
        Ok(())
    }
}
