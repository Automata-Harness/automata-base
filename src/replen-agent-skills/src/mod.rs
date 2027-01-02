//! Standard Agent Skills: `SKILL.md` parsing, compatible discovery and activation.
//!
//! This crate owns the **Skills** surface only. A skill is instructions and
//! supporting files; it has no Python tools, no MCP servers and no permission
//! grants. Tool packages live in `replen-repl-tools`; MCP servers live in
//! `replen-repl-mcp`.
//!
//! The format follows the Agent Skills specification: a directory containing a
//! `SKILL.md` with YAML frontmatter (`name`, `description`, optional `license`,
//! `compatibility`, `metadata`, `allowed-tools`) and a Markdown body. Unknown
//! frontmatter fields are tolerated and recorded, because other harnesses add
//! their own fields; `allowed-tools` is advisory and never becomes a permission
//! grant.
//!
//! Discovery scans the native and cross-client locations in deterministic
//! precedence order: project native (`.replen/skills`), project cross-client
//! (`.agents/skills`), then compatibility roots (`.claude/skills`,
//! `.opencode/skills`), followed by the user-scope equivalents. The first skill
//! of a given name wins and the shadowed copy is recorded.

#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_yaml::Value;

/// The file that defines one skill.
pub const SKILL_FILE: &str = "SKILL.md";

/// Maximum skill name length from the Agent Skills specification.
pub const NAME_MAX_CHARS: usize = 64;

/// Maximum description length from the Agent Skills specification.
pub const DESCRIPTION_MAX_CHARS: usize = 1024;

/// Maximum compatibility field length from the Agent Skills specification.
pub const COMPATIBILITY_MAX_CHARS: usize = 500;

/// The default recursion bound for grouped skill directories.
pub const MAX_SCAN_DEPTH: usize = 6;

/// A skill failure.
#[derive(Debug)]
pub enum SkillError {
    /// A file could not be read.
    Io {
        /// The path being read.
        path: PathBuf,
        /// The operating system error.
        source: io::Error,
    },
    /// A skill declaration is not valid.
    Invalid {
        /// The file or directory that is invalid.
        path: PathBuf,
        /// Why it is invalid.
        reason: String,
    },
}

impl SkillError {
    /// The path the failure names.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Io { path, .. } | Self::Invalid { path, .. } => path,
        }
    }
}

impl fmt::Display for SkillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Invalid { path, reason } => write!(f, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for SkillError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Invalid { .. } => None,
        }
    }
}

/// Which discovery scope a root belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// The checkout or workspace being worked in.
    Project,
    /// An ancestor directory's `.replen` extension layer.
    Ancestor,
    /// The operator's home configuration.
    User,
    /// An explicitly added root owned by the caller.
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
            Self::Custom => "custom",
        }
    }
}

/// The convention a discovery root follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// `<root>/.replen/skills`.
    Native,
    /// `<root>/.agents/skills` (cross-client).
    Agents,
    /// `<root>/.claude/skills` (compatibility).
    Claude,
    /// `<root>/.opencode/skills` (compatibility).
    OpenCode,
    /// A caller-supplied root.
    Custom,
}

impl Origin {
    /// The source label shown in listings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Native => ".replen",
            Self::Agents => ".agents",
            Self::Claude => ".claude",
            Self::OpenCode => ".opencode",
            Self::Custom => "custom",
        }
    }
}

/// Where a discovered skill came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    scope: Scope,
    origin: Origin,
    root: PathBuf,
}

impl Source {
    /// The scope.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The directory convention.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// The skills root the skill was found under.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A short label for listings, such as `project/.agents`.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}/{}", self.scope.label(), self.origin.label())
    }
}

/// One parsed Agent Skill.
#[derive(Debug, Clone)]
pub struct Skill {
    name: String,
    display_name: Option<String>,
    warnings: Vec<String>,
    description: String,
    license: Option<String>,
    compatibility: Option<String>,
    metadata: BTreeMap<String, String>,
    allowed_tools: Option<String>,
    unknown_fields: Vec<String>,
    raw_frontmatter: String,
    instructions: String,
    directory: PathBuf,
    path: PathBuf,
    source: Source,
}

impl Skill {
    /// The skill name, equal to its directory name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A non-canonical display label tolerated from another harness.
    ///
    /// `OpenCode` treats frontmatter `name` as a display label and derives the
    /// skill id from the path. When such a label slugifies to the directory
    /// name, the directory name stays the identity and the label is preserved
    /// here.
    #[must_use]
    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    /// Non-fatal compatibility warnings recorded while parsing.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The catalog description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The optional license field.
    #[must_use]
    pub fn license(&self) -> Option<&str> {
        self.license.as_deref()
    }

    /// The optional compatibility field.
    #[must_use]
    pub fn compatibility(&self) -> Option<&str> {
        self.compatibility.as_deref()
    }

    /// The canonical metadata map.
    #[must_use]
    pub const fn metadata(&self) -> &BTreeMap<String, String> {
        &self.metadata
    }

    /// The advisory `allowed-tools` field.
    ///
    /// This is never a permission grant.
    #[must_use]
    pub fn allowed_tools(&self) -> Option<&str> {
        self.allowed_tools.as_deref()
    }

    /// Frontmatter keys this crate does not define, preserved for diagnostics.
    #[must_use]
    pub fn unknown_fields(&self) -> &[String] {
        &self.unknown_fields
    }

    /// The original frontmatter block between the `---` fences.
    #[must_use]
    pub fn raw_frontmatter(&self) -> &str {
        &self.raw_frontmatter
    }

    /// The Markdown body loaded when the skill activates.
    #[must_use]
    pub fn instructions(&self) -> &str {
        &self.instructions
    }

    /// The skill directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The `SKILL.md` path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The discovery source.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }

    /// The one-line catalog entry.
    #[must_use]
    pub fn catalog_line(&self) -> String {
        format!("{}: {}", self.name, one_line(&self.description))
    }

    /// The catalog entry without the body.
    #[must_use]
    pub fn catalog_entry(&self) -> CatalogEntry {
        CatalogEntry {
            name: self.name.clone(),
            description: one_line(&self.description),
        }
    }

    /// List the regular files shipped beside `SKILL.md`, relative to the skill
    /// directory, sorted.
    ///
    /// Symlinks are not listed. A resource read resolves a symlink and refuses
    /// one that leaves the directory.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::Io`] when the directory cannot be walked.
    pub fn resources(&self) -> Result<Vec<String>, SkillError> {
        let canonical = fs::canonicalize(&self.directory).map_err(|source| SkillError::Io {
            path: self.directory.clone(),
            source,
        })?;
        let mut files = Vec::new();
        collect_files(&self.directory, &canonical, "", &mut files)?;
        files.sort();
        Ok(files)
    }

    /// Read one resource file, relative to the skill directory.
    ///
    /// Absolute paths, parent traversal and symlinks resolving outside the
    /// skill directory are refused.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::Invalid`] for an escaping path and
    /// [`SkillError::Io`] for a missing or unreadable file.
    pub fn read_resource(&self, relative: &str) -> Result<Vec<u8>, SkillError> {
        let relative_path = Path::new(relative);
        if relative_path.is_absolute()
            || relative_path.components().any(|part| {
                matches!(
                    part,
                    Component::ParentDir | Component::Prefix(_) | Component::RootDir
                )
            })
        {
            return Err(SkillError::Invalid {
                path: self.directory.join(relative_path),
                reason: format!("resource `{relative}` must be a relative path inside the skill"),
            });
        }
        let canonical_root =
            fs::canonicalize(&self.directory).map_err(|source| SkillError::Io {
                path: self.directory.clone(),
                source,
            })?;
        let target = self.directory.join(relative_path);
        let canonical_target = fs::canonicalize(&target).map_err(|source| SkillError::Io {
            path: target.clone(),
            source,
        })?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(SkillError::Invalid {
                path: target,
                reason: format!("resource `{relative}` resolves outside the skill directory"),
            });
        }
        if !canonical_target.is_file() {
            return Err(SkillError::Invalid {
                path: target,
                reason: format!("resource `{relative}` is not a regular file"),
            });
        }
        fs::read(&canonical_target).map_err(|source| SkillError::Io {
            path: target,
            source,
        })
    }

    /// Read one resource as UTF-8 text.
    ///
    /// # Errors
    ///
    /// Returns the read failure, or [`SkillError::Invalid`] when the file is not
    /// valid UTF-8.
    pub fn read_text_resource(&self, relative: &str) -> Result<String, SkillError> {
        let bytes = self.read_resource(relative)?;
        String::from_utf8(bytes).map_err(|error| SkillError::Invalid {
            path: self.directory.join(relative),
            reason: format!("resource is not valid UTF-8: {error}"),
        })
    }
}

fn collect_files(
    logical: &Path,
    canonical_root: &Path,
    relative: &str,
    files: &mut Vec<String>,
) -> Result<(), SkillError> {
    let directory = if relative.is_empty() {
        logical.to_path_buf()
    } else {
        logical.join(relative)
    };
    let entries = fs::read_dir(&directory).map_err(|source| SkillError::Io {
        path: directory.clone(),
        source,
    })?;
    let mut names: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    names.sort();
    for path in names {
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let next = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let metadata = fs::symlink_metadata(&path).map_err(|source| SkillError::Io {
            path: path.clone(),
            source,
        })?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_files(logical, canonical_root, &next, files)?;
        } else if metadata.is_file() && next != SKILL_FILE {
            let canonical = fs::canonicalize(&path).map_err(|source| SkillError::Io {
                path: path.clone(),
                source,
            })?;
            if canonical.starts_with(canonical_root) {
                files.push(next);
            }
        }
    }
    Ok(())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One catalog entry: only the name and description, never the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    name: String,
    description: String,
}

impl CatalogEntry {
    /// The skill name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The one-line description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

/// A root the catalog scans.
#[derive(Debug, Clone)]
struct Root {
    scope: Scope,
    origin: Origin,
    path: PathBuf,
}

/// The roots one discovery reads.
#[derive(Debug, Clone)]
pub struct Discovery {
    roots: Vec<Root>,
    max_depth: usize,
}

impl Discovery {
    /// An empty discovery with no roots.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            roots: Vec::new(),
            max_depth: MAX_SCAN_DEPTH,
        }
    }

    /// The standard roots for a workspace plus the current user's home.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        Self::for_workspace_in(root, home.as_deref(), xdg.as_deref())
    }

    /// The standard roots, with home and config home passed explicitly.
    ///
    /// Priority is workspace native/workspace cross-client roots, ancestor
    /// `.replen/skills` layers from nearest to farthest, global native, then
    /// the user cross-client roots.
    #[must_use]
    pub fn for_workspace_in(root: &Path, home: Option<&Path>, xdg_config: Option<&Path>) -> Self {
        let mut discovery = Self::new();
        discovery.roots.push(Root {
            scope: Scope::Project,
            origin: Origin::Native,
            path: root.join(".replen").join("skills"),
        });
        for origin in [Origin::Agents, Origin::Claude, Origin::OpenCode] {
            let directory = match origin {
                Origin::Native => Path::new(".replen").join("skills"),
                Origin::Agents => Path::new(".agents").join("skills"),
                Origin::Claude => Path::new(".claude").join("skills"),
                Origin::OpenCode => Path::new(".opencode").join("skills"),
                Origin::Custom => continue,
            };
            discovery.roots.push(Root {
                scope: Scope::Project,
                origin,
                path: root.join(directory),
            });
        }
        for layer in crate::replen_core::extension_layers(root, home, xdg_config) {
            match layer.kind {
                crate::replen_core::ExtensionLayerKind::Workspace => {}
                crate::replen_core::ExtensionLayerKind::Ancestor => discovery.roots.push(Root {
                    scope: Scope::Ancestor,
                    origin: Origin::Native,
                    path: layer.directory.join("skills"),
                }),
                crate::replen_core::ExtensionLayerKind::Global
                | crate::replen_core::ExtensionLayerKind::LegacyGlobal => {
                    discovery.roots.push(Root {
                        scope: Scope::User,
                        origin: Origin::Native,
                        path: layer.directory.join("skills"),
                    });
                }
            }
        }
        let config = xdg_config
            .filter(|path| path.is_absolute())
            .map(Path::to_path_buf)
            .or_else(|| home.map(|home| home.join(".config")));
        if let Some(home) = home {
            let config = config.unwrap_or_else(|| home.join(".config"));
            discovery.roots.push(Root {
                scope: Scope::User,
                origin: Origin::Agents,
                path: home.join(".agents").join("skills"),
            });
            discovery.roots.push(Root {
                scope: Scope::User,
                origin: Origin::Claude,
                path: home.join(".claude").join("skills"),
            });
            discovery.roots.push(Root {
                scope: Scope::User,
                origin: Origin::OpenCode,
                path: config.join("opencode").join("skills"),
            });
        }
        discovery
    }

    /// Add an explicit root.
    #[must_use]
    pub fn with_root(mut self, scope: Scope, origin: Origin, path: impl Into<PathBuf>) -> Self {
        self.roots.push(Root {
            scope,
            origin,
            path: path.into(),
        });
        self
    }

    /// Set the maximum directory depth searched below a root.
    #[must_use]
    pub const fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// The roots in scan order.
    #[must_use]
    pub fn roots(&self) -> Vec<(Scope, Origin, &Path)> {
        self.roots
            .iter()
            .map(|root| (root.scope, root.origin, root.path.as_path()))
            .collect()
    }
}

impl Default for Discovery {
    fn default() -> Self {
        Self::new()
    }
}

/// A lower-precedence skill hidden by a higher one of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    name: String,
    kept: PathBuf,
    shadowed: PathBuf,
}

impl Shadow {
    /// The skill name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The winning file.
    #[must_use]
    pub fn kept(&self) -> &Path {
        &self.kept
    }

    /// The shadowed file.
    #[must_use]
    pub fn shadowed(&self) -> &Path {
        &self.shadowed
    }
}

/// The installed Agent Skills.
#[derive(Debug, Default)]
pub struct Catalog {
    skills: BTreeMap<String, Skill>,
    shadowed: Vec<Shadow>,
    rejected: Vec<SkillError>,
    scanned: Vec<PathBuf>,
}

impl Catalog {
    /// Discover every skill under the discovery roots.
    #[must_use]
    pub fn load(discovery: &Discovery) -> Self {
        let mut catalog = Self::default();
        for root in &discovery.roots {
            if !root.path.is_dir() {
                continue;
            }
            catalog.scanned.push(root.path.clone());
            let mut directories = Vec::new();
            collect_skill_dirs(&root.path, 0, discovery.max_depth, &mut directories);
            directories.sort();
            for directory in directories {
                let path = directory.join(SKILL_FILE);
                match parse_file_at(
                    &path,
                    &directory,
                    Source {
                        scope: root.scope,
                        origin: root.origin,
                        root: root.path.clone(),
                    },
                ) {
                    Ok(skill) => {
                        if let Some(kept) = catalog.skills.get(&skill.name) {
                            catalog.shadowed.push(Shadow {
                                name: skill.name.clone(),
                                kept: kept.path.clone(),
                                shadowed: path,
                            });
                        } else {
                            catalog.skills.insert(skill.name.clone(), skill);
                        }
                    }
                    Err(error) => catalog.rejected.push(error),
                }
            }
        }
        catalog
    }

    /// Every installed skill, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&Skill> {
        self.skills.values().collect()
    }

    /// One skill by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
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

    /// Lower-precedence copies hidden by a higher-precedence skill.
    #[must_use]
    pub fn shadowed(&self) -> &[Shadow] {
        &self.shadowed
    }

    /// Declarations that were refused; each is isolated to its own directory.
    #[must_use]
    pub fn rejected(&self) -> &[SkillError] {
        &self.rejected
    }

    /// Roots that existed and were scanned.
    #[must_use]
    pub fn scanned(&self) -> &[PathBuf] {
        &self.scanned
    }

    /// The level-1 catalog sorted by name.
    #[must_use]
    pub fn entries(&self) -> Vec<CatalogEntry> {
        self.skills.values().map(Skill::catalog_entry).collect()
    }

    /// Whether every discovered declaration parsed.
    ///
    /// # Errors
    ///
    /// Returns the refusals when at least one was recorded.
    pub fn validate(&self) -> Result<(), &[SkillError]> {
        if self.rejected.is_empty() {
            Ok(())
        } else {
            Err(&self.rejected)
        }
    }
}

fn collect_skill_dirs(root: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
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
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        if directory.join(SKILL_FILE).is_file() {
            out.push(directory);
        } else {
            collect_skill_dirs(&directory, depth + 1, max_depth, out);
        }
    }
}

/// Parse one `SKILL.md` file against its parent directory.
///
/// # Errors
///
/// Returns a [`SkillError`] naming the file and the first invalid field.
pub fn parse_file(path: &Path) -> Result<Skill, SkillError> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    parse_file_at(
        path,
        directory,
        Source {
            scope: Scope::Custom,
            origin: Origin::Custom,
            root: directory.to_path_buf(),
        },
    )
}

fn parse_file_at(path: &Path, directory: &Path, source: Source) -> Result<Skill, SkillError> {
    let text = fs::read_to_string(path).map_err(|error| SkillError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    parse_text(&text, path, directory, source)
}

fn read_fields(frontmatter: &str) -> Result<(BTreeMap<String, Value>, Vec<String>), String> {
    match serde_yaml::from_str::<Value>(frontmatter) {
        Ok(value) => {
            let mapping = value
                .as_mapping()
                .ok_or_else(|| "frontmatter must be a YAML mapping".to_owned())?;
            let mut fields = BTreeMap::new();
            for (key, value) in mapping {
                let key = key
                    .as_str()
                    .ok_or_else(|| "frontmatter keys must be strings".to_owned())?;
                fields.insert(key.to_owned(), value.clone());
            }
            Ok((fields, Vec::new()))
        }
        Err(strict_error) => {
            let Some(fields) = parse_lenient_fields(frontmatter) else {
                return Err(format!("frontmatter is not valid YAML: {strict_error}"));
            };
            Ok((
                fields,
                vec![format!(
                    "frontmatter is not strict YAML ({strict_error}); parsed scalar fields leniently"
                )],
            ))
        }
    }
}

fn parse_text(
    text: &str,
    path: &Path,
    directory: &Path,
    source: Source,
) -> Result<Skill, SkillError> {
    let invalid = |reason: String| SkillError::Invalid {
        path: path.to_path_buf(),
        reason,
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (frontmatter, body) = split_frontmatter(text).map_err(&invalid)?;
    let (fields, mut warnings) = read_fields(frontmatter).map_err(&invalid)?;

    let directory_name = directory
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    validate_name(&directory_name).map_err(&invalid)?;
    let declared_name = required_string(&fields, "name", &invalid)?;
    let (name, display_name) = if validate_name(&declared_name).is_ok() {
        if declared_name != directory_name {
            return Err(invalid(format!(
                "name `{declared_name}` does not match its directory `{directory_name}`"
            )));
        }
        (directory_name, None)
    } else if declared_name.chars().any(|character| {
        !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-')
    }) && slugify(&declared_name) == directory_name
    {
        warnings.push(format!(
            "name `{declared_name}` is a display label, not a canonical skill name; using directory id `{directory_name}`"
        ));
        (directory_name, Some(declared_name))
    } else {
        validate_name(&declared_name).map_err(&invalid)?;
        return Err(invalid(format!(
            "name `{declared_name}` does not match its directory `{directory_name}`"
        )));
    };

    let description = required_string(&fields, "description", &invalid)?;
    if description.trim().is_empty() {
        return Err(invalid("description must not be empty".to_owned()));
    }
    if description.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(invalid(format!(
            "description is longer than {DESCRIPTION_MAX_CHARS} characters"
        )));
    }

    let license = optional_string(&fields, "license", &invalid)?;
    let compatibility = optional_string(&fields, "compatibility", &invalid)?;
    if let Some(value) = &compatibility
        && value.chars().count() > COMPATIBILITY_MAX_CHARS
    {
        return Err(invalid(format!(
            "compatibility is longer than {COMPATIBILITY_MAX_CHARS} characters"
        )));
    }
    let allowed_tools = optional_tools(&fields, &invalid)?;
    let metadata = parse_metadata(&fields, &invalid)?;
    let unknown_fields = fields
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "name" | "description" | "license" | "compatibility" | "metadata" | "allowed-tools"
            )
        })
        .cloned()
        .collect();

    Ok(Skill {
        name,
        display_name,
        warnings,
        description,
        license,
        compatibility,
        metadata,
        allowed_tools,
        unknown_fields,
        raw_frontmatter: frontmatter.to_owned(),
        instructions: body.trim_start_matches(['\n', '\r']).to_owned(),
        directory: directory.to_path_buf(),
        path: path.to_path_buf(),
        source,
    })
}

fn split_frontmatter(text: &str) -> Result<(&str, &str), String> {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Err("the file is empty; it needs YAML frontmatter".to_owned());
    };
    if first.trim_end_matches(['\r', '\n']).trim_end() != "---" {
        return Err(format!(
            "the file must start with `---` frontmatter, not {:?}",
            first.trim_end()
        ));
    }
    let mut offset = first.len();
    let mut closing = None;
    for line in lines {
        let content = line.trim_end_matches(['\r', '\n']);
        if content.trim_end() == "---" {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((closing_start, body_start)) = closing else {
        return Err("the YAML frontmatter is not closed with `---`".to_owned());
    };
    let frontmatter = &text[first.len()..closing_start];
    let body = &text[body_start..];
    Ok((frontmatter.trim_end_matches(['\r', '\n']), body))
}

fn required_string<F: Fn(String) -> SkillError>(
    fields: &BTreeMap<String, Value>,
    key: &str,
    invalid: &F,
) -> Result<String, SkillError> {
    let value = fields
        .get(key)
        .ok_or_else(|| invalid(format!("missing required frontmatter field `{key}`")))?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("frontmatter field `{key}` must be a string")))
}

fn optional_string<F: Fn(String) -> SkillError>(
    fields: &BTreeMap<String, Value>,
    key: &str,
    invalid: &F,
) -> Result<Option<String>, SkillError> {
    fields.get(key).map_or(Ok(None), |value| {
        value
            .as_str()
            .map(|text| Some(text.to_owned()))
            .ok_or_else(|| invalid(format!("frontmatter field `{key}` must be a string")))
    })
}

fn optional_tools<F: Fn(String) -> SkillError>(
    fields: &BTreeMap<String, Value>,
    invalid: &F,
) -> Result<Option<String>, SkillError> {
    match fields.get("allowed-tools") {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Sequence(items)) => {
            let mut tools = Vec::new();
            for item in items {
                let Some(tool) = item.as_str() else {
                    return Err(invalid(
                        "frontmatter field `allowed-tools` must be a string or list of strings"
                            .to_owned(),
                    ));
                };
                tools.push(tool.to_owned());
            }
            Ok(Some(tools.join(" ")))
        }
        Some(_) => Err(invalid(
            "frontmatter field `allowed-tools` must be a string or list of strings".to_owned(),
        )),
    }
}

/// Tolerant scalar frontmatter reader used only when strict YAML fails.
///
/// Other harnesses accept hand-written values such as
/// `description: Use when an item may be Architecture: required` where an
/// unquoted colon makes strict YAML fail. The fallback preserves those scalar
/// values and ignores indented blocks; it never overrides a valid YAML parse.
fn parse_lenient_fields(frontmatter: &str) -> Option<BTreeMap<String, Value>> {
    let mut fields = BTreeMap::new();
    let mut lines = frontmatter.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let (key, raw_value) = line.split_once(':')?;
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        let value = raw_value.trim();
        if value.is_empty() {
            let mut items = Vec::new();
            while lines
                .peek()
                .is_some_and(|next| next.is_empty() || next.starts_with(char::is_whitespace))
            {
                let Some(next) = lines.next() else {
                    break;
                };
                if let Some(item) = next.trim().strip_prefix("- ") {
                    items.push(Value::String(strip_quotes(item.trim()).to_owned()));
                }
            }
            if !items.is_empty() {
                fields.insert(key.to_owned(), Value::Sequence(items));
            }
            continue;
        }
        let value = strip_quotes(value);
        fields.insert(key.to_owned(), Value::String(value.to_owned()));
    }
    (!fields.is_empty()).then_some(fields)
}

fn strip_quotes(value: &str) -> &str {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn slugify(label: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for character in label.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(lower);
        } else {
            dash = true;
        }
    }
    slug
}

fn parse_metadata<F: Fn(String) -> SkillError>(
    fields: &BTreeMap<String, Value>,
    invalid: &F,
) -> Result<BTreeMap<String, String>, SkillError> {
    let Some(value) = fields.get("metadata") else {
        return Ok(BTreeMap::new());
    };
    let mapping = value
        .as_mapping()
        .ok_or_else(|| invalid("frontmatter field `metadata` must be a mapping".to_owned()))?;
    let mut metadata = BTreeMap::new();
    for (key, value) in mapping {
        let key = key
            .as_str()
            .ok_or_else(|| invalid("metadata keys must be strings".to_owned()))?;
        let rendered = match value {
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Null => String::new(),
            _ => {
                return Err(invalid(format!(
                    "metadata value for `{key}` must be a scalar"
                )));
            }
        };
        metadata.insert(key.to_owned(), rendered);
    }
    Ok(metadata)
}

/// Check the specification's skill name rules.
///
/// # Errors
///
/// Returns the reason the name is not a valid Agent Skills name.
pub fn validate_name(name: &str) -> Result<(), String> {
    let length = name.chars().count();
    if length == 0 || length > NAME_MAX_CHARS {
        return Err(format!(
            "name must be 1-{NAME_MAX_CHARS} characters, got {length}"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("name must not start or end with a hyphen".to_owned());
    }
    if name.contains("--") {
        return Err("name must not contain consecutive hyphens".to_owned());
    }
    if let Some(character) = name.chars().find(|character| {
        !(character.is_ascii_lowercase() || character.is_ascii_digit() || *character == '-')
    }) {
        return Err(format!(
            "name contains `{character}`; only lowercase ASCII letters, digits and hyphens are allowed"
        ));
    }
    Ok(())
}

/// A set of activated skills over one catalog.
#[derive(Debug)]
pub struct Activations<'a> {
    catalog: &'a Catalog,
    active: BTreeSet<String>,
}

impl<'a> Activations<'a> {
    /// No active skill yet.
    #[must_use]
    pub const fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            active: BTreeSet::new(),
        }
    }

    /// Activate one skill.
    ///
    /// Returns `true` when this call changed the active set; activating an
    /// already-active skill is idempotent and returns `false`.
    ///
    /// # Errors
    ///
    /// Returns the unknown name when no installed skill has it.
    pub fn activate(&mut self, name: &str) -> Result<bool, String> {
        if self.catalog.get(name).is_none() {
            let names: Vec<&str> = self.catalog.skills.keys().map(String::as_str).collect();
            return Err(format!(
                "unknown skill `{name}`; installed skills: {}",
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                }
            ));
        }
        Ok(self.active.insert(name.to_owned()))
    }

    /// Deactivate one skill; returns whether it was active.
    pub fn deactivate(&mut self, name: &str) -> bool {
        self.active.remove(name)
    }

    /// Whether a skill is active.
    #[must_use]
    pub fn is_active(&self, name: &str) -> bool {
        self.active.contains(name)
    }

    /// Active skill names, sorted.
    #[must_use]
    pub fn active(&self) -> Vec<&str> {
        self.active.iter().map(String::as_str).collect()
    }

    /// Active bodies as `(name, instructions)`, sorted by name.
    #[must_use]
    pub fn active_bodies(&self) -> Vec<(&str, &str)> {
        self.active
            .iter()
            .filter_map(|name| {
                self.catalog
                    .get(name)
                    .map(|skill| (skill.name(), skill.instructions()))
            })
            .collect()
    }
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

    fn skill(name: &str, extra: &str, body: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: A test skill for {name}. Use when testing.\n{extra}---\n{body}"
        )
    }

    #[test]
    fn parses_standard_frontmatter_and_tolerates_unknown_fields() -> TestResult {
        let dir = TempDir::new("agent-skills-parse")?;
        let root = dir.path().join("pdf-tools");
        let path = root.join(SKILL_FILE);
        write(
            &path,
            "---\nname: pdf-tools\ndescription: Extract PDF text. Use when handling PDFs.\nlicense: MIT\ncompatibility: Requires Python 3.14.\nmetadata:\n  author: test\n  version: 1\nallowed-tools: Read Bash(git:*)\ndisable-model-invocation: true\n---\n# Body\n",
        )?;
        let parsed = parse_file(&path)?;
        assert_eq!(parsed.name(), "pdf-tools");
        assert_eq!(parsed.license(), Some("MIT"));
        assert_eq!(parsed.compatibility(), Some("Requires Python 3.14."));
        assert_eq!(
            parsed.metadata().get("author").map(String::as_str),
            Some("test")
        );
        assert_eq!(
            parsed.metadata().get("version").map(String::as_str),
            Some("1")
        );
        assert_eq!(parsed.allowed_tools(), Some("Read Bash(git:*)"));
        assert_eq!(parsed.unknown_fields(), ["disable-model-invocation"]);
        assert!(parsed.instructions().starts_with("# Body"));
        assert!(
            parsed
                .raw_frontmatter()
                .contains("disable-model-invocation")
        );
        Ok(())
    }

    #[test]
    fn tolerates_ecosystem_frontmatter_quirks() -> TestResult {
        let dir = TempDir::new("agent-skills-compat")?;
        let root = dir.path().join("desktop-rice");
        let path = root.join(SKILL_FILE);
        write(
            &path,
            "---\nname: Desktop Rice\ndescription: Use when an item may be Architecture: required.\nallowed-tools:\n  - Read\n  - Bash(git:*)\n---\nbody\n",
        )?;
        let parsed = parse_file(&path)?;
        assert_eq!(parsed.name(), "desktop-rice");
        assert_eq!(parsed.display_name(), Some("Desktop Rice"));
        assert_eq!(
            parsed.description(),
            "Use when an item may be Architecture: required."
        );
        assert_eq!(parsed.allowed_tools(), Some("Read Bash(git:*)"));
        assert_ne!(parsed.warnings(), [] as [String; 0]);
        Ok(())
    }

    #[test]
    fn accepts_1024_character_description_and_long_bodies() -> TestResult {
        let dir = TempDir::new("agent-skills-limits")?;
        let root = dir.path().join("long-skill");
        let path = root.join(SKILL_FILE);
        let description = "a".repeat(DESCRIPTION_MAX_CHARS);
        let body = "line\n".repeat(900);
        write(
            &path,
            &format!("---\nname: long-skill\ndescription: {description}\n---\n{body}"),
        )?;
        let parsed = parse_file(&path)?;
        assert_eq!(parsed.description().len(), DESCRIPTION_MAX_CHARS);
        assert_eq!(parsed.instructions().lines().count(), 900);
        Ok(())
    }

    #[test]
    fn rejects_spec_violations_but_not_style() -> TestResult {
        let dir = TempDir::new("agent-skills-reject")?;
        let too_long = format!(
            "---\nname: too-long\ndescription: {}\n---\nbody\n",
            "x".repeat(1025)
        );
        for (name, content, needle) in [
            (
                "bad-name",
                "---\nname: bad--name\ndescription: Test.\n---\nbody\n",
                "consecutive hyphens",
            ),
            (
                "mismatch",
                "---\nname: other\ndescription: Test.\n---\nbody\n",
                "does not match its directory",
            ),
            ("too-long", too_long.as_str(), "longer than 1024"),
            (
                "no-description",
                "---\nname: no-description\n---\nbody\n",
                "missing required frontmatter field",
            ),
            ("unclosed", "---\nname: unclosed\n", "not closed"),
        ] {
            let root = dir.path().join(name);
            let path = root.join(SKILL_FILE);
            write(&path, content)?;
            let Some(error) = parse_file(&path).err() else {
                return Err(format!("invalid skill {name} was accepted").into());
            };
            assert!(error.to_string().contains(needle), "{error}");
        }
        Ok(())
    }

    #[test]
    fn discovery_precedence_and_shadowing() -> TestResult {
        let dir = TempDir::new("agent-skills-discovery")?;
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".config");
        for (base, marker) in [
            (root.join(".agents/skills"), "agents"),
            (root.join(".replen/skills"), "native"),
            (root.join(".claude/skills"), "claude"),
            (home.join(".agents/skills"), "user"),
        ] {
            let directory = base.join("review");
            write(
                &directory.join(SKILL_FILE),
                &skill("review", "", &format!("{marker} body")),
            )?;
        }
        let discovery = Discovery::for_workspace_in(&root, Some(&home), Some(&xdg));
        let catalog = Catalog::load(&discovery);
        let review = catalog.get("review").ok_or("review missing")?;
        assert_eq!(review.source().scope(), Scope::Project);
        assert_eq!(review.source().origin(), Origin::Native);
        assert_eq!(review.instructions(), "native body");
        assert_eq!(catalog.shadowed().len(), 3);
        assert!(catalog.rejected().is_empty());
        assert!(catalog.validate().is_ok());
        Ok(())
    }

    #[test]
    fn malformed_skill_is_isolated_and_grouped_skills_are_found() -> TestResult {
        let dir = TempDir::new("agent-skills-group")?;
        let root = dir.path().join("repo");
        let skills = root.join(".agents/skills");
        write(&skills.join("good/SKILL.md"), &skill("good", "", "good"))?;
        write(
            &skills.join("bad/SKILL.md"),
            "---\nname: bad\ndescription: x\n",
        )?;
        write(
            &skills.join("team/release/SKILL.md"),
            &skill("release", "", "release"),
        )?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, None, None));
        assert_eq!(catalog.len(), 2);
        assert!(catalog.get("good").is_some());
        assert!(catalog.get("release").is_some());
        assert_eq!(catalog.rejected().len(), 1);
        assert!(catalog.validate().is_err());
        Ok(())
    }

    #[test]
    fn resources_are_safe_and_activation_is_idempotent() -> TestResult {
        let dir = TempDir::new("agent-skills-resources")?;
        let root = dir.path().join("repo");
        let skill_dir = root.join(".agents/skills/review");
        write(
            &skill_dir.join(SKILL_FILE),
            &skill("review", "", "review body"),
        )?;
        write(&skill_dir.join("references/guide.md"), "guide")?;
        write(&skill_dir.join("scripts/run.py"), "print('ok')\n")?;
        write(&root.join("secret.txt"), "secret")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret.txt"), skill_dir.join("escape.md"))?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, None, None));
        let skill = catalog.get("review").ok_or("review missing")?;
        let resources = skill.resources()?;
        assert_eq!(resources, vec!["references/guide.md", "scripts/run.py"]);
        assert_eq!(skill.read_text_resource("references/guide.md")?, "guide");
        #[cfg(unix)]
        assert!(skill.read_resource("escape.md").is_err());
        assert!(skill.read_resource("../secret.txt").is_err());
        let mut active = Activations::new(&catalog);
        assert!(active.activate("review")?);
        assert!(!active.activate("review")?);
        assert_eq!(active.active_bodies(), vec![("review", "review body")]);
        assert!(active.deactivate("review"));
        let empty: [(&str, &str); 0] = [];
        assert_eq!(active.active_bodies(), empty);
        assert!(active.activate("missing").is_err());
        Ok(())
    }

    #[test]
    fn ancestor_native_skills_layer_is_searched_after_workspace() -> TestResult {
        let dir = TempDir::new("agent-skills-ancestors")?;
        let outer = dir.path().join("outer");
        let root = outer.join("repo");
        write(
            &outer.join(".replen/skills/review/SKILL.md"),
            &skill("review", "", "outer body"),
        )?;
        let catalog = Catalog::load(&Discovery::for_workspace_in(&root, None, None));
        let review = catalog.get("review").ok_or("ancestor skill missing")?;
        assert_eq!(review.instructions(), "outer body");
        assert_eq!(review.source().scope(), Scope::Ancestor);
        Ok(())
    }
}
