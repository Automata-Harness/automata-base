//! The typed shape of a `SKILL.toml`.
//!
//! One file declares metadata, instructions, Python tools, MCP servers,
//! declared permissions and activation conditions (ADR-0004). These are the
//! types it is parsed into; the rules that refuse a declaration live in
//! [`crate::replen_skills::manifest`], which is the only place that knows a key name - except
//! for `[[mcp]]`, whose type and reader are [`crate::replen_skills::mcp`]'s because a
//! declaration of a server, its environment and its tools is more than a field
//! of this table.
//!
//! Two properties are worth stating here because they are structural rather
//! than checked:
//!
//! - **A skill's name is its directory's name.** Discovery reads
//!   `<skills>/<name>/SKILL.toml`, so a declaration that disagrees with its
//!   directory is refused rather than trusted. That makes a name unique per
//!   layer for free: one directory cannot be two skills.
//! - **A layer is a precedence, not a permission.** The layer a skill was read
//!   from decides which declaration wins a conflict and nothing else; a
//!   skill's `[permissions]` are a declaration of need that is intersected with
//!   the calling agent's profile (ADR-0003, rule 1), never widened by being
//!   installed from a higher layer.

use core::fmt;
use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::replen_skills::mcp::Declaration;

/// The longest a skill name may be, in characters.
pub const NAME_MAX_CHARS: usize = 64;

/// The longest a catalog description may be, in characters.
///
/// The description is the whole catalog entry until the skill activates, and
/// the budget is roughly a hundred tokens per skill (SPEC.md, mechanism 12). A
/// description that does not fit in a couple of hundred characters is a
/// description that has started explaining the instructions.
pub const DESCRIPTION_MAX_CHARS: usize = 200;

/// The number of lines an `instructions` block must stay under.
///
/// The bound is exclusive: 499 lines is accepted, 500 is refused. Progressive
/// disclosure is the reason it exists - the instructions are loaded whole when
/// a skill activates, so a skill that needs a thousand lines needs to be two
/// skills or to read a file it declares a permission for.
pub const INSTRUCTION_LINE_BOUND: usize = 500;

/// Where a skill was read from, highest precedence first.
///
/// The ordering is the conflict rule: the earlier variant wins, and only it may
/// declare `override = true` to shadow the later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    /// `<project>/<marker>/skills`.
    Project,
    /// `<workspace>/<marker>/skills`.
    Workspace,
    /// `~/.config/replen/skills`.
    Global,
}

impl Layer {
    /// The layer's name, as a refusal spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Global => "global",
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a skill name is not a slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillNameError {
    /// The name is empty.
    Empty,
    /// The name is longer than [`NAME_MAX_CHARS`].
    TooLong,
    /// The name starts with something other than a lowercase ASCII letter.
    First(char),
    /// The name contains a character a slug cannot carry.
    Character(char),
    /// The name ends with a `-`.
    TrailingDash,
}

impl fmt::Display for SkillNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("it is empty"),
            Self::TooLong => write!(f, "it is longer than {NAME_MAX_CHARS} characters"),
            Self::First(character) => write!(
                f,
                "it starts with `{character}`; a name starts with a lowercase ASCII letter"
            ),
            Self::Character(character) => write!(
                f,
                "it contains `{character}`; a name carries lowercase letters, digits and `-`"
            ),
            Self::TrailingDash => f.write_str("it ends with `-`"),
        }
    }
}

impl std::error::Error for SkillNameError {}

/// A skill's identity: a kebab-case slug.
///
/// Compared exactly, so `Triage` is refused rather than folded onto `triage`.
/// A name is also a directory name, and a directory that silently changed
/// spelling on the way through a parser would not be an identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillName(String);

impl SkillName {
    /// Check a name.
    ///
    /// # Errors
    ///
    /// [`SkillNameError::Empty`] for no characters, [`SkillNameError::First`]
    /// when the first character is not a lowercase ASCII letter,
    /// [`SkillNameError::TooLong`] above [`NAME_MAX_CHARS`],
    /// [`SkillNameError::Character`] outside lowercase letters, digits and
    /// `-`, and [`SkillNameError::TrailingDash`] for a trailing `-`.
    pub fn parse(text: &str) -> Result<Self, SkillNameError> {
        let Some(first) = text.chars().next() else {
            return Err(SkillNameError::Empty);
        };
        if !first.is_ascii_lowercase() {
            return Err(SkillNameError::First(first));
        }
        if text.chars().count() > NAME_MAX_CHARS {
            return Err(SkillNameError::TooLong);
        }
        for character in text.chars() {
            if !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-') {
                return Err(SkillNameError::Character(character));
            }
        }
        if text.ends_with('-') {
            return Err(SkillNameError::TrailingDash);
        }
        Ok(Self(text.to_owned()))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Borrow<str> for SkillName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Who may see a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Installed for this workspace only.
    Internal,
    /// May be rendered to an external MCP client.
    Public,
}

impl Visibility {
    /// The word the declaration uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Public => "public",
        }
    }
}

/// Whether a skill is offered to the model or only by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation {
    /// The catalog offers it when a trigger matches the task.
    Auto,
    /// Only an explicit request activates it.
    Manual,
}

impl Activation {
    /// The word the declaration uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        }
    }
}

/// How an MCP server the skill declares is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// A process the harness spawns and talks to over its pipes.
    Stdio,
    /// An endpoint that is already running.
    Http,
}

impl Transport {
    /// The word the declaration uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// What a filesystem grant allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read only.
    Read,
    /// Read and write.
    Write,
}

impl Access {
    /// The prefix the declaration uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// One `filesystem` grant, as `read:<path>` or `write:<path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    access: Access,
    path: String,
}

impl Grant {
    /// Parse one entry of `permissions.filesystem`.
    ///
    /// The path is a declaration, not a boundary: it is intersected with the
    /// calling agent's profile at dispatch, and a grant that names `/` gets
    /// nothing extra (docs/skills.md). What is checked here is the *capability*
    /// half, which is the half a typo can silently turn into no capability at
    /// all.
    ///
    /// # Errors
    ///
    /// A message naming the defect when the text has no `:`, names a
    /// capability other than `read` or `write`, or names no path.
    pub fn parse(text: &str) -> Result<Self, String> {
        let Some((capability, path)) = text.split_once(':') else {
            return Err(format!(
                "`{text}` is not a capability; a grant is `read:<path>` or `write:<path>`"
            ));
        };
        let access = match capability {
            "read" => Access::Read,
            "write" => Access::Write,
            other => {
                return Err(format!(
                    "`{other}` is not a known capability; the known ones are `read` and `write`"
                ));
            }
        };
        if path.is_empty() {
            return Err(format!(
                "`{text}` names no path; a grant is `read:<path>` or `write:<path>`"
            ));
        }
        Ok(Self {
            access,
            path: path.to_owned(),
        })
    }

    /// What the grant allows.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// What the grant is over.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.access.as_str(), self.path)
    }
}

/// One `permissions.ui` grant, as `inject:<app>`.
///
/// Driving an application is input injection, so the declaration names the
/// application it may inject into. The capability half is closed: `inject` is
/// the only word, and `drive:fixture` or `click:fixture` is refused rather
/// than accepted as an inert string. An application target is the id the
/// adapter's cassette records, not a window title and not a process name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiGrant {
    app: String,
}

impl UiGrant {
    /// Parse one entry of `permissions.ui`.
    ///
    /// # Errors
    ///
    /// A message naming the defect when the text has no `:`, names a
    /// capability other than `inject`, or names no application.
    pub fn parse(text: &str) -> Result<Self, String> {
        let Some((capability, app)) = text.split_once(':') else {
            return Err(format!(
                "`{text}` is not a ui grant; a grant is `inject:<app>`"
            ));
        };
        if capability != "inject" {
            return Err(format!(
                "`{capability}` is not a known ui capability; the only one is `inject`"
            ));
        }
        if app.is_empty() {
            return Err(format!(
                "`{text}` names no application; a grant is `inject:<app>`"
            ));
        }
        if !app.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        }) {
            return Err(format!(
                "`{app}` is not an application target; a target carries letters, digits, `.`, `_` and `-`"
            ));
        }
        Ok(Self {
            app: app.to_owned(),
        })
    }

    /// The application target the grant covers.
    #[must_use]
    pub fn app(&self) -> &str {
        &self.app
    }

    /// The capability half.
    #[must_use]
    pub const fn capability(&self) -> &'static str {
        "inject"
    }
}

impl fmt::Display for UiGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "inject:{}", self.app)
    }
}

/// The cassette a clean-room proof replays.
///
/// The path is resolved inside the skill directory at parse time: a cassette a
/// skill reaches outside its own directory is not a cassette it ships, and a
/// skill is vendored and pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CassetteProof {
    cassette: PathBuf,
}

impl CassetteProof {
    /// The resolved cassette path.
    #[must_use]
    pub fn cassette(&self) -> &Path {
        &self.cassette
    }

    pub(crate) const fn new(cassette: PathBuf) -> Self {
        Self { cassette }
    }
}

/// The capabilities a skill declares it needs.
///
/// Every field is a declaration of need, never a grant. An empty value and an
/// absent table mean the same thing, which is why `[permissions]` with nothing
/// in it is not a refusal.
///
/// # Where the intersection lives
///
/// `SPEC.md` 5: "A higher layer cannot widen a lower layer's permission.
/// Addons and skills intersect with the caller's profile." That intersection is
/// [`crate::replen_skills::worker::PermissionSet::intersect`]'s, and only its: the declared
/// text is resolved to absolute paths by
/// [`crate::replen_skills::worker::PermissionSet::from_skill`], met with the caller's set, and
/// every grant that was reduced or removed is named in
/// [`crate::replen_skills::EffectivePermissions::narrowings`]. A matcher on this type would be
/// a second answer to "may this path be touched", and a second answer is how a
/// `docs/../../etc/shadow` declaration gets covered by a `docs` grant. What is
/// left here is the declaration, and the refusal that reads it is
/// [`crate::replen_skills::mcp::Refusal`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions {
    filesystem: Vec<Grant>,
    network: bool,
    subprocess: bool,
    ui: Vec<UiGrant>,
}

impl Permissions {
    /// The filesystem grants, in declaration order.
    #[must_use]
    pub fn filesystem(&self) -> &[Grant] {
        &self.filesystem
    }

    /// Whether the skill declares network access.
    #[must_use]
    pub const fn network(&self) -> bool {
        self.network
    }

    /// Whether the skill declares that it spawns processes.
    #[must_use]
    pub const fn subprocess(&self) -> bool {
        self.subprocess
    }

    /// The application targets the skill declares it may inject input into.
    #[must_use]
    pub fn ui(&self) -> &[UiGrant] {
        &self.ui
    }

    /// Whether the skill declares nothing at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.filesystem.is_empty() && !self.network && !self.subprocess && self.ui.is_empty()
    }
}

/// The `[python]` table: the module a skill's tools live in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Python {
    module: String,
    pure: bool,
    requirements: Vec<String>,
}

impl Python {
    /// The dotted module name, relative to the skill directory.
    #[must_use]
    pub fn module(&self) -> &str {
        &self.module
    }

    /// Whether the module is a pure function over JSON.
    ///
    /// A pure module reads no file, opens no socket and spawns no process, so
    /// it runs in a worker with no capabilities at all.
    #[must_use]
    pub const fn pure(&self) -> bool {
        self.pure
    }

    /// The pinned distributions the module needs.
    #[must_use]
    pub fn requirements(&self) -> &[String] {
        &self.requirements
    }
}

/// A `module:attribute` pair naming one callable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    module: String,
    attribute: String,
}

impl Entry {
    /// Parse a tool entry.
    ///
    /// # Errors
    ///
    /// A message naming the defect when the text has no `:`, the module is not
    /// a dotted Python identifier, or the attribute is not an identifier.
    pub fn parse(text: &str) -> Result<Self, String> {
        let Some((module, attribute)) = text.split_once(':') else {
            return Err(format!(
                "`{text}` is not a tool entry; an entry is `module:attribute`, as in \
                 `build_log_triage:triage`"
            ));
        };
        if !is_dotted_identifier(module) {
            return Err(format!(
                "`{module}` is not a module name; a module is dotted Python identifiers, as in \
                 `tools.needs_entry`"
            ));
        }
        if !is_identifier(attribute) {
            return Err(format!(
                "`{attribute}` is not an attribute name; an attribute is a Python identifier"
            ));
        }
        Ok(Self {
            module: module.to_owned(),
            attribute: attribute.to_owned(),
        })
    }

    /// The module the callable lives in.
    #[must_use]
    pub fn module(&self) -> &str {
        &self.module
    }

    /// The attribute the callable is bound to.
    #[must_use]
    pub fn attribute(&self) -> &str {
        &self.attribute
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.module, self.attribute)
    }
}

/// One `[tools.<name>]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    name: String,
    entry: Entry,
    description: String,
}

impl Tool {
    /// The tool's name, which is also the table's key.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The callable behind the tool.
    #[must_use]
    pub const fn entry(&self) -> &Entry {
        &self.entry
    }

    /// What the tool does, in one line, for the tool catalog.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

/// One skill, as it is installed.
#[derive(Debug, Clone)]
pub struct Skill {
    name: SkillName,
    version: String,
    description: String,
    category: String,
    visibility: Visibility,
    activation: Activation,
    triggers: Vec<String>,
    instructions: String,
    license: Option<String>,
    dependencies: Vec<SkillName>,
    overrides: bool,
    python: Option<Python>,
    tools: BTreeMap<String, Tool>,
    mcp: Vec<Declaration>,
    permissions: Permissions,
    cleanroom: Option<CassetteProof>,
    layer: Layer,
    path: PathBuf,
    directory: PathBuf,
}

impl Skill {
    /// The identity.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The declared version.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The one line that is the whole catalog entry.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The catalog grouping.
    #[must_use]
    pub fn category(&self) -> &str {
        &self.category
    }

    /// Who may see it.
    #[must_use]
    pub const fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// How it is activated.
    #[must_use]
    pub const fn activation(&self) -> Activation {
        self.activation
    }

    /// The phrases that activate it, when it is activated automatically.
    #[must_use]
    pub fn triggers(&self) -> &[String] {
        &self.triggers
    }

    /// The instructions, loaded whole when the skill activates.
    #[must_use]
    pub fn instructions(&self) -> &str {
        &self.instructions
    }

    /// How many lines the instructions occupy.
    #[must_use]
    pub fn instructions_line_count(&self) -> usize {
        self.instructions.lines().count()
    }

    /// The licence, when the declaration carries one.
    #[must_use]
    pub fn license(&self) -> Option<&str> {
        self.license.as_deref()
    }

    /// The skills this one needs installed.
    #[must_use]
    pub fn dependencies(&self) -> &[SkillName] {
        &self.dependencies
    }

    /// Whether this declaration shadows a lower layer's skill of the same name.
    #[must_use]
    pub const fn overrides(&self) -> bool {
        self.overrides
    }

    /// The `[python]` table, when the skill has one.
    #[must_use]
    pub const fn python(&self) -> Option<&Python> {
        self.python.as_ref()
    }

    /// The tools the skill registers, by name.
    #[must_use]
    pub const fn tools(&self) -> &BTreeMap<String, Tool> {
        &self.tools
    }

    /// The MCP servers the skill declares, in declaration order.
    #[must_use]
    pub fn mcp(&self) -> &[Declaration] {
        &self.mcp
    }

    /// The cassette the skill's clean-room proof replays, when it declares one.
    #[must_use]
    pub const fn cleanroom(&self) -> Option<&CassetteProof> {
        self.cleanroom.as_ref()
    }

    /// The capabilities the skill declares it needs.
    #[must_use]
    pub const fn permissions(&self) -> &Permissions {
        &self.permissions
    }

    /// The layer it was read from.
    #[must_use]
    pub const fn layer(&self) -> Layer {
        self.layer
    }

    /// The `SKILL.toml` itself.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory the manifest sits in, which is the skill's vendoring root.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The catalog entry: the name and the description, and nothing else.
    ///
    /// This is the ~100-token-per-skill line the catalog shows until a skill
    /// activates (SPEC.md, mechanism 12), so it is the only rendering of a
    /// skill that may happen on every turn.
    #[must_use]
    pub fn catalog_line(&self) -> String {
        format!("{}: {}", self.name, self.description)
    }
}

/// Assemble a skill from parts the reader has already checked key by key.
///
/// Kept as a single constructor rather than a struct literal at the call site
/// so the fields cannot be filled in a different order in two places, and so
/// the invariant checks that span two keys have one home.
pub(crate) struct Parts {
    pub(crate) name: SkillName,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) category: String,
    pub(crate) visibility: Visibility,
    pub(crate) activation: Activation,
    pub(crate) triggers: Vec<String>,
    pub(crate) instructions: String,
    pub(crate) license: Option<String>,
    pub(crate) dependencies: Vec<SkillName>,
    pub(crate) overrides: bool,
    pub(crate) python: Option<Python>,
    pub(crate) tools: BTreeMap<String, Tool>,
    pub(crate) mcp: Vec<Declaration>,
    pub(crate) permissions: Permissions,
    pub(crate) cleanroom: Option<CassetteProof>,
}

impl Skill {
    pub(crate) fn assemble(parts: Parts, layer: Layer, path: PathBuf) -> Self {
        let directory = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        Self {
            name: parts.name,
            version: parts.version,
            description: parts.description,
            category: parts.category,
            visibility: parts.visibility,
            activation: parts.activation,
            triggers: parts.triggers,
            instructions: parts.instructions,
            license: parts.license,
            dependencies: parts.dependencies,
            overrides: parts.overrides,
            python: parts.python,
            tools: parts.tools,
            mcp: parts.mcp,
            permissions: parts.permissions,
            cleanroom: parts.cleanroom,
            layer,
            path,
            directory,
        }
    }
}

/// Constructors the reader uses to build the declared parts.
/// Whether a Python module is a pure function over JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PythonPurity {
    /// Pure function over JSON.
    Pure,
    /// May read files, open sockets or spawn processes under grants.
    Impure,
}

impl From<bool> for PythonPurity {
    fn from(value: bool) -> Self {
        if value { Self::Pure } else { Self::Impure }
    }
}

impl Python {
    pub(crate) const fn new(
        module: String,
        purity: PythonPurity,
        requirements: Vec<String>,
    ) -> Self {
        Self {
            module,
            pure: matches!(purity, PythonPurity::Pure),
            requirements,
        }
    }
}

impl Tool {
    pub(crate) const fn new(name: String, entry: Entry, description: String) -> Self {
        Self {
            name,
            entry,
            description,
        }
    }
}

/// Whether a skill declares network access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkAccess {
    /// Network access is declared.
    Allowed,
    /// Network access is not declared.
    Denied,
}

impl From<bool> for NetworkAccess {
    fn from(value: bool) -> Self {
        if value { Self::Allowed } else { Self::Denied }
    }
}

/// Whether a skill declares subprocess execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubprocessAccess {
    /// Subprocess execution is declared.
    Allowed,
    /// Subprocess execution is not declared.
    Denied,
}

impl From<bool> for SubprocessAccess {
    fn from(value: bool) -> Self {
        if value { Self::Allowed } else { Self::Denied }
    }
}

impl Permissions {
    pub(crate) const fn new(
        filesystem: Vec<Grant>,
        network: NetworkAccess,
        subprocess: SubprocessAccess,
        ui: Vec<UiGrant>,
    ) -> Self {
        Self {
            filesystem,
            network: matches!(network, NetworkAccess::Allowed),
            subprocess: matches!(subprocess, SubprocessAccess::Allowed),
            ui,
        }
    }
}

/// Whether `text` is a Python identifier.
#[must_use]
pub fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Whether `text` is dotted Python identifiers, as in `tools.needs_entry`.
#[must_use]
pub fn is_dotted_identifier(text: &str) -> bool {
    !text.is_empty() && text.split('.').all(is_identifier)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_skills::worker::PermissionSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_name_is_a_kebab_case_slug() -> TestResult {
        assert_eq!(
            SkillName::parse("build-log-triage")?.as_str(),
            "build-log-triage"
        );
        assert_eq!(SkillName::parse("x1")?.as_str(), "x1");
        assert_eq!(SkillName::parse("Triage"), Err(SkillNameError::First('T')));
        assert_eq!(
            SkillName::parse("triage_me"),
            Err(SkillNameError::Character('_'))
        );
        assert_eq!(
            SkillName::parse("triage-"),
            Err(SkillNameError::TrailingDash)
        );
        assert_eq!(SkillName::parse(""), Err(SkillNameError::Empty));
        assert_eq!(
            SkillName::parse(&"a".repeat(NAME_MAX_CHARS + 1)),
            Err(SkillNameError::TooLong)
        );
        Ok(())
    }

    #[test]
    fn a_grant_names_a_capability_and_a_path() -> TestResult {
        let grant = Grant::parse("read:crates/**")?;
        assert_eq!(grant.access(), Access::Read);
        assert_eq!(grant.path(), "crates/**");
        assert_eq!(grant.to_string(), "read:crates/**");
        assert!(Grant::parse("execute:.").is_err());
        assert!(Grant::parse("read").is_err());
        assert!(Grant::parse("read:").is_err());
        Ok(())
    }

    #[test]
    fn a_ui_grant_names_one_application_and_one_capability() -> TestResult {
        let grant = UiGrant::parse("inject:fixture")?;
        assert_eq!(grant.capability(), "inject");
        assert_eq!(grant.app(), "fixture");
        assert_eq!(grant.to_string(), "inject:fixture");
        assert!(UiGrant::parse("drive:fixture").is_err());
        assert!(UiGrant::parse("inject").is_err());
        assert!(UiGrant::parse("inject:").is_err());
        assert!(UiGrant::parse("inject:two windows").is_err());
        Ok(())
    }

    /// The declaration cannot widen the caller's application set.
    #[test]
    fn permission_intersection_ui_never_widens_the_caller() -> TestResult {
        let (_directory, root) = workspace("schema-ui-widen")?;
        let declared = PermissionSet::from_skill(&ui_permissions(&["fixture"]), &root)?;
        let caller = PermissionSet::from_skill(&ui_permissions(&["canvas"]), &root)?;

        let effective = declared.intersect(&caller)?;
        assert!(!effective.granted().drives("fixture"));
        assert!(!effective.granted().drives("canvas"));
        assert_eq!(effective.narrowings().len(), 1, "{effective:?}");
        assert_eq!(effective.narrowings()[0].subject(), "inject:fixture");

        // The caller that holds the target keeps exactly that target, and a
        // second grant the caller holds does not join the skill's set.
        let caller = PermissionSet::from_skill(&ui_permissions(&["fixture", "canvas"]), &root)?;
        let effective = declared.intersect(&caller)?;
        assert!(effective.granted().drives("fixture"));
        assert!(!effective.granted().drives("canvas"));
        assert!(effective.narrowings().is_empty(), "{effective:?}");
        Ok(())
    }

    #[test]
    fn an_entry_is_a_module_and_an_attribute() -> TestResult {
        let entry = Entry::parse("tools.needs_entry:run")?;
        assert_eq!(entry.module(), "tools.needs_entry");
        assert_eq!(entry.attribute(), "run");
        assert_eq!(entry.to_string(), "tools.needs_entry:run");
        assert!(Entry::parse("tools.needs_entry").is_err());
        assert!(Entry::parse(":run").is_err());
        assert!(Entry::parse("tools:needs-entry").is_err());
        assert!(Entry::parse("tools..x:run").is_err());
        Ok(())
    }

    #[test]
    fn an_identifier_is_a_python_name() {
        assert!(is_identifier("needs_entry"));
        assert!(is_identifier("_private"));
        assert!(!is_identifier("1st"));
        assert!(!is_identifier("needs-entry"));
        assert!(!is_identifier(""));
        assert!(is_dotted_identifier("tools.needs_entry"));
        assert!(!is_dotted_identifier("tools."));
    }

    /// A set of grants, from the spellings a declaration uses.
    fn permissions(
        grants: &[&str],
        network: impl Into<NetworkAccess>,
        subprocess: impl Into<SubprocessAccess>,
    ) -> Permissions {
        let filesystem = grants
            .iter()
            .map(|text| match Grant::parse(text) {
                Ok(grant) => grant,
                Err(reason) => panic!("the test's grant parses: {reason}"),
            })
            .collect();
        Permissions::new(filesystem, network.into(), subprocess.into(), Vec::new())
    }

    /// A set with one ui grant per target, from the spellings a declaration uses.
    fn ui_permissions(targets: &[&str]) -> Permissions {
        let ui = targets
            .iter()
            .map(|target| match UiGrant::parse(&format!("inject:{target}")) {
                Ok(grant) => grant,
                Err(reason) => panic!("the test's ui grant parses: {reason}"),
            })
            .collect();
        Permissions::new(
            Vec::new(),
            NetworkAccess::Denied,
            SubprocessAccess::Denied,
            ui,
        )
    }

    /// One side of an intersection, resolved the way the crate resolves it.
    ///
    /// Every test below goes through [`PermissionSet`], which is the point: the
    /// declaration on its own is text, and the algebra that decides whether one
    /// set covers another is the worker's.
    fn set(
        root: &Path,
        grants: &[&str],
        network: impl Into<NetworkAccess>,
        subprocess: impl Into<SubprocessAccess>,
    ) -> Result<PermissionSet, crate::replen_skills::PermissionError> {
        PermissionSet::from_skill(&permissions(grants, network, subprocess), root)
    }

    /// The workspace every path in these tests is relative to.
    fn workspace(name: &str) -> Result<(TempDir, PathBuf), Box<dyn std::error::Error>> {
        let directory = TempDir::new(name)?;
        let root = directory.path().join("workspace");
        std::fs::create_dir_all(root.join("crates"))?;
        std::fs::create_dir_all(root.join("docs"))?;
        Ok((directory, root.canonicalize()?))
    }

    /// The intersection is the smaller of the two, in both directions.
    #[test]
    fn permission_intersection_is_never_a_union() -> TestResult {
        let (_directory, root) = workspace("schema-union")?;
        let agent = set(&root, &["read:src"], false, true)?;
        let declared = set(&root, &["read:src"], true, false)?;

        let effective = declared.intersect(&agent)?;
        assert!(
            !effective.granted().network(),
            "the skill's network survived the caller's silence"
        );
        assert!(
            !effective.granted().subprocess(),
            "the skill's subprocess survived the caller's silence"
        );
        assert_eq!(effective.granted().filesystem().len(), 1);
        // Only `network` is named: the skill never declared `subprocess`, so
        // there was nothing there to narrow.
        assert_eq!(effective.narrowings().len(), 1, "{effective:?}");
        assert_eq!(effective.narrowings()[0].subject(), "network");

        // The other direction: the caller's capabilities are not the skill's, so
        // a skill that declares nothing gets nothing however much it is given.
        let bare = PermissionSet::from_skill(&Permissions::default(), &root)?;
        assert!(bare.intersect(&agent)?.granted().is_empty());
        Ok(())
    }

    /// A grant the caller covers as written survives with no narrowing named.
    #[test]
    fn permission_intersection_keeps_a_grant_the_gate_covers() -> TestResult {
        let (_directory, root) = workspace("schema-covers")?;

        // `.` is the workspace root, so it covers a directory under it.
        let declared = set(&root, &["read:crates/**"], false, false)?;
        let agent = set(&root, &["read:."], false, false)?;
        let effective = declared.intersect(&agent)?;
        assert!(
            effective.narrowings().is_empty(),
            "a covered declaration was narrowed: {:?}",
            effective.narrowings()
        );
        assert_eq!(effective.granted().filesystem().len(), 1);
        assert_eq!(
            effective.granted().filesystem()[0].path(),
            root.join("crates")
        );
        assert!(effective.granted().is_subset_of(&agent)?);

        // `write` carries `read`, so the same access on the same path is
        // covered as written.
        let declared = set(&root, &["write:docs"], false, false)?;
        let agent = set(&root, &["write:docs"], false, false)?;
        let effective = declared.intersect(&agent)?;
        assert_eq!(effective.narrowings().len(), 0);
        assert_eq!(effective.granted().filesystem()[0].access(), Access::Write);
        Ok(())
    }

    /// A grant the caller covers only in part is narrowed to the meet, and the
    /// narrowing is named rather than dropped in silence.
    #[test]
    fn permission_intersection_narrows_a_grant_the_gate_only_partly_covers() -> TestResult {
        let (_directory, root) = workspace("schema-narrows")?;

        // Write where the caller reads: the meet is a read of the same path.
        let declared = set(&root, &["write:."], false, false)?;
        let agent = set(&root, &["read:."], false, false)?;
        let effective = declared.intersect(&agent)?;
        assert_eq!(effective.granted().filesystem().len(), 1);
        assert_eq!(effective.granted().filesystem()[0].access(), Access::Read);
        assert_eq!(effective.narrowings().len(), 1, "{effective:?}");
        assert!(
            effective.narrowings()[0].subject().starts_with("write:"),
            "{effective:?}"
        );

        // A wider path than the caller's: the meet is the caller's path, never
        // the declaration's.
        let wide = set(&root, &["read:src"], false, false)?;
        let narrow = set(&root, &["read:src/foo"], false, false)?;
        let effective = wide.intersect(&narrow)?;
        assert_eq!(
            effective.granted().filesystem()[0].path(),
            root.join("src/foo")
        );
        assert!(effective.granted().is_subset_of(&narrow)?);

        // An absolute path under a relative root is not covered at all.
        let absolute = set(&root, &["read:/etc"], false, false)?;
        let effective = absolute.intersect(&set(&root, &["read:."], false, false)?)?;
        assert!(effective.granted().filesystem().is_empty(), "{effective:?}");
        assert_eq!(effective.narrowings().len(), 1);
        Ok(())
    }

    /// A declaration cannot climb out of the caller's tree, in any shape.
    ///
    /// The three `..` rows are the reviewer's probe, and every one of them was
    /// covered by string prefix before the algebra was the worker's: the
    /// `dir/**` branch and the bare-prefix branch compared text, and
    /// `docs/../../etc/shadow` starts with `docs/`. A grant nobody made is the
    /// one thing the intersection may not produce, so a path that climbs out is
    /// refused outright rather than compared, and an absolute path is compared
    /// as a path - which a relative grant cannot cover.
    #[test]
    fn permission_intersection_a_dot_dot_declaration_is_never_covered() -> TestResult {
        let (_directory, root) = workspace("schema-dot-dot")?;

        // The gate is not consulted for these three: the path climbs out
        // whatever directory it is compared against, so it is refused before a
        // grant is looked for. Each row names the gate it was probed with.
        for (held, declared) in [
            ("read:docs", "read:docs/../../etc/shadow"),
            ("read:src/foo", "read:src/foo/../bar"),
            ("read:src/**", "read:src/a/../../etc"),
        ] {
            let caller = set(&root, &[held], false, false)?;
            let error = set(&root, &[declared], false, false)
                .err()
                .unwrap_or_else(|| panic!("`{declared}` under `{held}` resolved"));
            assert!(
                matches!(
                    error,
                    crate::replen_skills::PermissionError::ParentEscape { .. }
                ),
                "`{declared}` under `{held}` was refused for the wrong reason: {error}"
            );
            assert!(
                caller.filesystem().len() == 1,
                "the gate is what the declaration would have been covered by"
            );
        }

        // The absolute row: it is a path, not a climb, so it resolves - and a
        // relative grant does not reach it.
        let absolute = set(&root, &["read:/etc/shadow"], false, false)?;
        let effective = absolute.intersect(&set(&root, &["read:docs"], false, false)?)?;
        assert!(effective.granted().filesystem().is_empty(), "{effective:?}");
        Ok(())
    }

    /// The rule the item turns on: a declaration cannot widen a narrowing.
    #[test]
    fn permission_intersection_a_declaration_cannot_widen_a_narrowing() -> TestResult {
        let (_directory, root) = workspace("schema-widen")?;
        let operator = set(&root, &["read:src"], true, false)?;
        let skill = set(
            &root,
            &["write:src", "read:.", "read:src/lib.rs"],
            true,
            true,
        )?;

        assert!(
            !skill.is_subset_of(&operator)?,
            "the skill was read as covered by the operator, so nothing refuses it"
        );
        let effective = skill.intersect(&operator)?;
        assert!(
            effective.granted().is_subset_of(&operator)?,
            "the effective set widened the operator's narrowing"
        );
        assert!(
            !effective.granted().subprocess(),
            "the operator has no subprocess"
        );
        assert!(effective.granted().network());
        let subjects = effective
            .narrowings()
            .iter()
            .map(crate::replen_skills::Narrowing::subject)
            .collect::<Vec<_>>();
        let named = |prefix: &str| subjects.iter().any(|subject| subject.starts_with(prefix));
        assert!(named("write:"), "the write was not named: {subjects:?}");
        assert!(
            named("read:"),
            "the widened root was not named: {subjects:?}"
        );
        assert!(
            named("subprocess"),
            "the process grant was not named: {subjects:?}"
        );
        Ok(())
    }

    /// An empty gate is a gate with no opinion, and it grants nothing.
    #[test]
    fn permission_intersection_an_empty_gate_grants_nothing() -> TestResult {
        let (_directory, root) = workspace("schema-empty-gate")?;
        let skill = set(&root, &["read:.", "write:docs"], true, true)?;
        let effective = skill.intersect(&PermissionSet::empty())?;
        assert!(effective.granted().is_empty());
        assert_eq!(
            effective.narrowings().len(),
            4,
            "every declaration was narrowed and each is named: {:?}",
            effective.narrowings()
        );
        Ok(())
    }
}
