//! Reading one `SKILL.toml` into a [`Skill`].
//!
//! `SKILL.toml` is the only skill format (ADR-0004). This module reads that
//! file and nothing else: there is no fallback path, no second extension, and
//! no place where a directory is probed for a Markdown document. The one
//! mention of a Markdown file in this crate is in
//! [`SkillError::MissingManifest`], and it is there to *refuse* a directory that
//! carries one - a `SKILL.md` sitting beside a `SKILL.toml` is never opened,
//! and a directory holding only a `SKILL.md` is reported as a skill with no
//! declaration rather than quietly skipped.
//!
//! # The document
//!
//! ```toml
//! [skill]
//! name = "build-log-triage"
//! version = "0.1.0"
//! description = "Parse build logs, group failures, report the first actionable error."
//! category = "build"
//! visibility = "internal"
//! activation = "auto"
//! triggers = ["build failed", "triage log"]
//! instructions = """..."""
//!
//! [python]
//! module = "build_log_triage"
//! pure = false                    # `true` would forbid the `[permissions]` below
//!
//! [tools.triage]
//! entry = "build_log_triage:triage"
//! description = "Group build failures by target."
//!
//! [[mcp]]
//! name = "obsidian"
//! transport = "stdio"
//! command = "obsidian-mcp"
//!
//! [permissions]
//! filesystem = ["read:."]
//! network = false
//! subprocess = true               # a `stdio` server is a process the harness spawns
//! ```
//!
//! This block is parsed by `tests/documented.rs`, because rustdoc does not run
//! `toml` fences and an example that cannot be parsed is an example that will
//! drift. It is the *host* shape: it declares `[permissions]` and a `stdio`
//! server, so `pure` is `false` and `subprocess` is `true`. A pure skill
//! declares neither, and `docs/skills.md` shows both variants beside the rules
//! that force the split.
//!
//! # What is refused that a permissive reader would accept
//!
//! Every rule below is an error, never a warning, and every one of them names
//! the key it is about:
//!
//! - **An unknown key**, at the top level and inside every table. A skill
//!   cannot smuggle a field a future version might interpret, and a typo cannot
//!   silently become a default.
//! - **A name that is not a slug**, and a name that disagrees with the
//!   directory it sits in. Discovery reads `<skills>/<name>/SKILL.toml`, so the
//!   two spellings are the same fact and are checked to be the same fact.
//! - **A description that is not one sentence**, is longer than
//!   [`DESCRIPTION_MAX_CHARS`], or spans several lines. The description is the
//!   whole catalog entry, so a second sentence is a second catalog entry.
//! - **Instructions at or over [`INSTRUCTION_LINE_BOUND`] lines**, or empty.
//! - **A tool entry that does not resolve**: `module:attribute` shape, and the
//!   module must name a `.py` file inside the skill directory after symlink
//!   resolution. A module outside it is refused even when it exists, because a
//!   skill is vendored and pinned and may not reach code it does not ship.
//! - **A permission that is not a known capability**: the capability half of a
//!   `read:<path>` grant is checked against `read` and `write`, so
//!   `execute:.` is refused instead of being accepted as an inert string.
//! - **A pure skill that declares permissions.** `pure = true` means JSON in,
//!   JSON out, with no host access; a declaration that contradicts it is
//!   refused rather than resolved in either direction.
//! - **An MCP server the permissions do not cover**: a `stdio` server is a
//!   spawned process and needs `subprocess = true`; an `http` server opens a
//!   socket and needs `network = true`.
//! - **An `http` server with a command, or a `stdio` server with a URL.** The
//!   transport decides which of the two the server has.
//! - **An unpinned requirement.** A requirement is `distribution==version`;
//!   anything looser is a runtime fetch, which no layer may do (ADR-0003,
//!   rule 3).
//! - **A dependency on itself.**
//!
//! # What is not checked here
//!
//! That a dependency *exists*, and that two layers do not claim one name, are
//! questions about the catalog rather than about one file. They are answered in
//! [`crate::replen_skills::catalog`].
//!
//! The item that owns this crate also asks that a description "says when to use
//! the skill". That half is documentation, not a rule: no rung-1 check
//! separates "when" from "what" without refusing good descriptions - the
//! worked example in the item itself is `Parse build logs, group failures,
//! report the first actionable error.`, which says what. What a machine can
//! decide is that the description is one sentence, one line, and bounded, and
//! that is what this module enforces.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use toml::{Table, Value};

use crate::replen_skills::error::SkillError;
use crate::replen_skills::mcp::Declaration;
use crate::replen_skills::schema::{
    Activation, CassetteProof, DESCRIPTION_MAX_CHARS, Entry, Grant, INSTRUCTION_LINE_BOUND, Layer,
    Permissions, Python, Skill, SkillName, Tool, Transport, UiGrant, Visibility,
    is_dotted_identifier, is_identifier,
};

/// The one file a skill is declared in.
pub const MANIFEST: &str = "SKILL.toml";

/// The name of the Markdown view, which this crate never reads.
///
/// It is spelled once, here, and used only to report that a directory holding
/// one has no declaration. It is never opened, never parsed, and never written.
const MARKDOWN_VIEW: &str = "SKILL.md";

/// The keys a `SKILL.toml` may have at its top level.
const KEYS: [&str; 6] = [
    "skill",
    "python",
    "tools",
    "mcp",
    "permissions",
    "cleanroom",
];

/// The keys `[skill]` may have.
const SKILL_KEYS: [&str; 11] = [
    "name",
    "version",
    "description",
    "category",
    "visibility",
    "activation",
    "triggers",
    "instructions",
    "license",
    "dependencies",
    "override",
];

/// The keys `[python]` may have.
const PYTHON_KEYS: [&str; 3] = ["module", "pure", "requirements"];

/// The keys `[tools.<name>]` may have.
const TOOL_KEYS: [&str; 2] = ["entry", "description"];

/// The keys `[permissions]` may have.
const PERMISSION_KEYS: [&str; 4] = ["filesystem", "network", "subprocess", "ui"];

/// The keys `[cleanroom]` may have.
const CLEANROOM_KEYS: [&str; 1] = ["cassette"];

/// Read one `SKILL.toml`.
///
/// `path` is the manifest itself, and `layer` is the layer it was found in, so
/// that a conflict can name both sides.
///
/// # Errors
///
/// Returns [`SkillError`] when the file cannot be read, is not valid TOML, or
/// breaks any rule in the module documentation. The refusal names the file and
/// the key.
pub fn parse(path: &Path, layer: Layer) -> Result<Skill, SkillError> {
    let text = fs::read_to_string(path).map_err(|source| SkillError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let table = text.parse::<Table>().map_err(|error| SkillError::Syntax {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;

    let root = Ctx::new(path, "");
    refuse_unknown(&root, &table, &KEYS)?;

    let skill = required_table(&root, &table, "skill")?;
    let declared = Ctx::new(path, "skill");
    refuse_unknown(&declared, skill, &SKILL_KEYS)?;

    let directory = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    let name = read_name(&declared, skill, &directory)?;
    let version = string(&declared, skill, "version")?;
    check_version(&declared, &version)?;
    let description = string(&declared, skill, "description")?;
    check_description(&declared, &description)?;
    let category = string(&declared, skill, "category")?;
    check_slug(&declared, "category", &category)?;
    let visibility = read_visibility(&declared, skill)?;
    let activation = read_activation(&declared, skill)?;
    let triggers = read_triggers(&declared, skill, activation)?;
    let instructions = read_instructions(&declared, skill)?;
    let license = opt_string(&declared, skill, "license")?;
    let dependencies = read_dependencies(&declared, skill, &name)?;
    let overrides = opt_flag(&declared, skill, "override")?;

    let python = read_python(&root, &table, &directory)?;
    let tools = read_tools(&root, &table, &directory, python.as_ref())?;
    let mcp = crate::replen_skills::mcp::read(&root, &table)?;
    let permissions = read_permissions(&root, &table)?;
    let cleanroom = read_cleanroom(&root, &table, &directory)?;

    check_purity(path, python.as_ref(), &permissions)?;
    check_mcp_permissions(path, &mcp, &permissions)?;
    check_ui_proof(path, &permissions, cleanroom.as_ref())?;

    Ok(Skill::assemble(
        crate::replen_skills::schema::Parts {
            name,
            version,
            description,
            category,
            visibility,
            activation,
            triggers,
            instructions,
            license,
            dependencies,
            overrides,
            python,
            tools,
            mcp,
            permissions,
            cleanroom,
        },
        layer,
        path.to_path_buf(),
    ))
}

/// Whether `directory` holds a `SKILL.toml`.
///
/// Discovery asks this before calling [`parse`], so that a directory without a
/// declaration is reported rather than read.
pub(crate) fn declares_itself(directory: &Path) -> bool {
    directory.join(MANIFEST).is_file()
}

/// The `SKILL.md` beside a manifest, when there is one.
///
/// Existence only. This crate never reads the file: it reports it so that a
/// directory holding nothing but a Markdown view produces a refusal that names
/// the format instead of an empty catalog.
pub(crate) fn markdown_beside(directory: &Path) -> Option<PathBuf> {
    let candidate = directory.join(MARKDOWN_VIEW);
    candidate.is_file().then_some(candidate)
}

/// A document and the key prefix its keys are reported under.
pub(crate) struct Ctx<'a> {
    path: &'a Path,
    scope: &'a str,
}

impl<'a> Ctx<'a> {
    pub(crate) const fn new(path: &'a Path, scope: &'a str) -> Self {
        Self { path, scope }
    }

    /// The file the keys belong to.
    pub(crate) const fn path(&self) -> &'a Path {
        self.path
    }

    /// The key as the author spells it, prefixed by the enclosing scope.
    fn key(&self, key: &str) -> String {
        if self.scope.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.scope)
        }
    }

    pub(crate) fn invalid(&self, key: &str, reason: impl Into<String>) -> SkillError {
        SkillError::Invalid {
            path: self.path.to_path_buf(),
            key: self.key(key),
            reason: reason.into(),
        }
    }
}

/// Refuse a key the document does not define, at whatever level it is called.
pub(crate) fn refuse_unknown(ctx: &Ctx, table: &Table, allowed: &[&str]) -> Result<(), SkillError> {
    for key in table.keys() {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        let known = allowed.join(", ");
        return Err(ctx.invalid(
            key,
            format!("it is not a key a skill declares; the keys here are {known}"),
        ));
    }
    Ok(())
}

/// The name a value has, for a type refusal that says what was found.
pub(crate) const fn describe(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Boolean(_) => "a boolean",
        Value::Datetime(_) => "a datetime",
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

/// A required table.
fn required_table<'a>(ctx: &Ctx, parent: &'a Table, key: &str) -> Result<&'a Table, SkillError> {
    match parent.get(key) {
        Some(Value::Table(table)) => Ok(table),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be a table", describe(other)),
        )),
        None => Err(ctx.invalid(
            key,
            format!("it is required; a skill declares itself in `[{key}]`"),
        )),
    }
}

/// An optional table.
fn optional_table<'a>(
    ctx: &Ctx,
    parent: &'a Table,
    key: &str,
) -> Result<Option<&'a Table>, SkillError> {
    match parent.get(key) {
        Some(Value::Table(table)) => Ok(Some(table)),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be a table", describe(other)),
        )),
        None => Ok(None),
    }
}

/// A required string.
pub(crate) fn string(ctx: &Ctx, table: &Table, key: &str) -> Result<String, SkillError> {
    match table.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be a string", describe(other)),
        )),
        None => Err(ctx.invalid(key, "it is required")),
    }
}

/// An optional string, refused when it is present but empty.
pub(crate) fn opt_string(
    ctx: &Ctx,
    table: &Table,
    key: &str,
) -> Result<Option<String>, SkillError> {
    match table.get(key) {
        Some(Value::String(text)) if text.trim().is_empty() => {
            Err(ctx.invalid(key, "it is empty; leave the key out instead"))
        }
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be a string", describe(other)),
        )),
        None => Ok(None),
    }
}

/// A required boolean.
fn boolean(ctx: &Ctx, table: &Table, key: &str) -> Result<bool, SkillError> {
    match table.get(key) {
        Some(Value::Boolean(flag)) => Ok(*flag),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be `true` or `false`", describe(other)),
        )),
        None => Err(ctx.invalid(key, "it is required")),
    }
}

/// An optional boolean, `false` when absent.
fn opt_flag(ctx: &Ctx, table: &Table, key: &str) -> Result<bool, SkillError> {
    match table.get(key) {
        Some(Value::Boolean(flag)) => Ok(*flag),
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be `true` or `false`", describe(other)),
        )),
        None => Ok(false),
    }
}

/// An optional array of strings.
pub(crate) fn opt_strings(ctx: &Ctx, table: &Table, key: &str) -> Result<Vec<String>, SkillError> {
    match table.get(key) {
        Some(Value::Array(items)) => {
            let mut strings = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(text) => strings.push(text.clone()),
                    other => {
                        return Err(ctx.invalid(
                            &format!("{key}[{index}]"),
                            format!("it is {}; it must be a string", describe(other)),
                        ));
                    }
                }
            }
            Ok(strings)
        }
        Some(other) => Err(ctx.invalid(
            key,
            format!("it is {}; it must be an array of strings", describe(other)),
        )),
        None => Ok(Vec::new()),
    }
}

/// Read `skill.name`, and check it against the directory the file sits in.
fn read_name(ctx: &Ctx, table: &Table, directory: &Path) -> Result<SkillName, SkillError> {
    let text = string(ctx, table, "name")?;
    let name = SkillName::parse(&text).map_err(|reason| ctx.invalid("name", reason.to_string()))?;
    let folder = directory
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    if folder != name.as_str() {
        return Err(ctx.invalid(
            "name",
            format!(
                "it is `{name}` but the directory is `{folder}`; a skill is named by its \
                 directory, so discovery and the declaration cannot disagree"
            ),
        ));
    }
    Ok(name)
}

/// Check `major.minor.patch`, with an optional pre-release or build suffix.
fn check_version(ctx: &Ctx, text: &str) -> Result<(), SkillError> {
    let (core, suffix) = text
        .find(['-', '+'])
        .map_or((text, None), |at| (&text[..at], Some(&text[at + 1..])));
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(ctx.invalid(
            "version",
            format!("`{text}` is not a version; a version is `major.minor.patch`, as in `0.1.0`"),
        ));
    }
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || !suffix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    {
        return Err(ctx.invalid(
            "version",
            format!("`{text}` has a suffix that is not a pre-release or build tag"),
        ));
    }
    Ok(())
}

/// Check that a string is a one-line description.
fn check_one_line(ctx: &Ctx, key: &str, text: &str) -> Result<(), SkillError> {
    if text.trim().is_empty() {
        return Err(ctx.invalid(key, "it is empty"));
    }
    if text.contains('\n') || text.contains('\r') {
        return Err(ctx.invalid(
            key,
            "it is not one line; the catalog shows one line per skill",
        ));
    }
    if text.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(ctx.invalid(
            key,
            format!(
                "it is {} characters; the bound is {DESCRIPTION_MAX_CHARS}, which is what keeps \
                 the catalog to roughly a hundred tokens per skill",
                text.chars().count()
            ),
        ));
    }
    Ok(())
}

/// Check `skill.description`: one line, one sentence, bounded.
fn check_description(ctx: &Ctx, text: &str) -> Result<(), SkillError> {
    check_one_line(ctx, "description", text)?;
    let mut characters: Vec<char> = text.chars().collect();
    let Some(last) = characters.pop() else {
        return Err(ctx.invalid("description", "it is empty"));
    };
    if !matches!(last, '.' | '?' | '!') {
        return Err(ctx.invalid(
            "description",
            format!("it does not end with `.`, `?` or `!`; it ends with `{last}`, and the description is one sentence"),
        ));
    }
    if characters
        .windows(2)
        .any(|pair| matches!(pair[0], '.' | '?' | '!') && pair[1] == ' ')
    {
        return Err(ctx.invalid(
            "description",
            "it is more than one sentence; the description is the whole catalog entry, so a \
             second sentence is a second entry",
        ));
    }
    Ok(())
}

/// Check that a string is a slug, without turning it into a skill name.
pub(crate) fn check_slug(ctx: &Ctx, key: &str, text: &str) -> Result<(), SkillError> {
    SkillName::parse(text)
        .map(|_| ())
        .map_err(|reason| ctx.invalid(key, reason.to_string()))
}

fn read_visibility(ctx: &Ctx, table: &Table) -> Result<Visibility, SkillError> {
    match string(ctx, table, "visibility")?.as_str() {
        "internal" => Ok(Visibility::Internal),
        "public" => Ok(Visibility::Public),
        other => Err(ctx.invalid(
            "visibility",
            format!("`{other}` is not a visibility; the two are `internal` and `public`"),
        )),
    }
}

fn read_activation(ctx: &Ctx, table: &Table) -> Result<Activation, SkillError> {
    match string(ctx, table, "activation")?.as_str() {
        "auto" => Ok(Activation::Auto),
        "manual" => Ok(Activation::Manual),
        other => Err(ctx.invalid(
            "activation",
            format!("`{other}` is not an activation; the two are `auto` and `manual`"),
        )),
    }
}

fn read_triggers(
    ctx: &Ctx,
    table: &Table,
    activation: Activation,
) -> Result<Vec<String>, SkillError> {
    let triggers = opt_strings(ctx, table, "triggers")?;
    for (index, trigger) in triggers.iter().enumerate() {
        check_one_line(ctx, &format!("triggers[{index}]"), trigger)?;
    }
    if activation == Activation::Auto && triggers.is_empty() {
        return Err(ctx.invalid(
            "triggers",
            "an `auto` skill needs at least one trigger; a skill nothing can activate is dead \
             weight in the catalog",
        ));
    }
    Ok(triggers)
}

fn read_instructions(ctx: &Ctx, table: &Table) -> Result<String, SkillError> {
    let instructions = string(ctx, table, "instructions")?;
    if instructions.trim().is_empty() {
        return Err(ctx.invalid(
            "instructions",
            "it is empty; an activated skill with nothing to say occupies the context for nothing",
        ));
    }
    let lines = instructions.lines().count();
    if lines >= INSTRUCTION_LINE_BOUND {
        return Err(ctx.invalid(
            "instructions",
            format!(
                "it is {lines} lines; the bound is under {INSTRUCTION_LINE_BOUND}, because the \
                 instructions are loaded whole on activation and progressive disclosure depends \
                 on the body staying small"
            ),
        ));
    }
    Ok(instructions)
}

fn read_dependencies(
    ctx: &Ctx,
    table: &Table,
    name: &SkillName,
) -> Result<Vec<SkillName>, SkillError> {
    let declared = opt_strings(ctx, table, "dependencies")?;
    let mut dependencies = Vec::with_capacity(declared.len());
    for (index, text) in declared.iter().enumerate() {
        let dependency = SkillName::parse(text)
            .map_err(|reason| ctx.invalid(&format!("dependencies[{index}]"), reason.to_string()))?;
        if &dependency == name {
            return Err(ctx.invalid(
                &format!("dependencies[{index}]"),
                "a skill cannot depend on itself",
            ));
        }
        dependencies.push(dependency);
    }
    Ok(dependencies)
}

fn read_python(ctx: &Ctx, root: &Table, directory: &Path) -> Result<Option<Python>, SkillError> {
    let Some(table) = optional_table(ctx, root, "python")? else {
        return Ok(None);
    };
    let python = Ctx::new(ctx.path, "python");
    refuse_unknown(&python, table, &PYTHON_KEYS)?;
    let module = string(&python, table, "module")?;
    if !is_dotted_identifier(&module) {
        return Err(python.invalid(
            "module",
            format!("`{module}` is not a module name; a module is dotted Python identifiers"),
        ));
    }
    let pure = boolean(&python, table, "pure")?;
    let requirements = opt_strings(&python, table, "requirements")?;
    for (index, requirement) in requirements.iter().enumerate() {
        check_requirement(&python, index, requirement)?;
    }
    if resolve_module(directory, &module).is_none() {
        return Err(python.invalid(
            "module",
            format!(
                "`{module}` does not resolve to a file inside {}; a skill is vendored and \
                 pinned, so `{}` must ship beside its SKILL.toml",
                directory.display(),
                module.replace('.', "/") + ".py"
            ),
        ));
    }
    Ok(Some(Python::new(module, pure.into(), requirements)))
}

/// Check that a requirement is pinned, and is not a URL or a path.
fn check_requirement(ctx: &Ctx, index: usize, text: &str) -> Result<(), SkillError> {
    let key = format!("requirements[{index}]");
    if text.contains("://") || text.starts_with('.') || text.starts_with('/') {
        return Err(ctx.invalid(
            &key,
            format!("`{text}` is a location, not a pinned distribution; no layer fetches code at runtime"),
        ));
    }
    let Some((name, version)) = text.split_once("==") else {
        return Err(ctx.invalid(
            &key,
            format!("`{text}` is not pinned; a requirement is `distribution==version`"),
        ));
    };
    if name.is_empty()
        || version.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(ctx.invalid(
            &key,
            format!("`{text}` is not pinned; a requirement is `distribution==version`"),
        ));
    }
    Ok(())
}

fn read_tools(
    ctx: &Ctx,
    root: &Table,
    directory: &Path,
    python: Option<&Python>,
) -> Result<BTreeMap<String, Tool>, SkillError> {
    let Some(table) = optional_table(ctx, root, "tools")? else {
        return Ok(BTreeMap::new());
    };
    let mut tools = BTreeMap::new();
    for (name, value) in table {
        if !is_identifier(name) {
            return Err(Ctx::new(ctx.path, "tools").invalid(
                name,
                format!("`{name}` is not a tool name; a tool is a Python identifier, because it is called as an attribute"),
            ));
        }
        let scope = format!("tools.{name}");
        let tool = Ctx::new(ctx.path, &scope);
        let Value::Table(declaration) = value else {
            return Err(ctx.invalid(
                &scope,
                format!(
                    "it is {}; a tool is a table, `[tools.{name}]`",
                    describe(value)
                ),
            ));
        };
        refuse_unknown(&tool, declaration, &TOOL_KEYS)?;
        let text = string(&tool, declaration, "entry")?;
        let entry = Entry::parse(&text).map_err(|reason| tool.invalid("entry", reason))?;
        let description = string(&tool, declaration, "description")?;
        check_one_line(&tool, "description", &description)?;
        let own_module = python.is_some_and(|python| python.module() == entry.module());
        if !own_module && resolve_module(directory, entry.module()).is_none() {
            return Err(tool.invalid(
                "entry",
                format!(
                    "`{}` does not resolve to a file inside {}; a skill is vendored and pinned, \
                     so the module it calls must ship beside its SKILL.toml",
                    entry.module(),
                    directory.display()
                ),
            ));
        }
        tools.insert(name.clone(), Tool::new(name.clone(), entry, description));
    }
    Ok(tools)
}

fn read_permissions(ctx: &Ctx, root: &Table) -> Result<Permissions, SkillError> {
    let Some(table) = optional_table(ctx, root, "permissions")? else {
        return Ok(Permissions::default());
    };
    let permissions = Ctx::new(ctx.path, "permissions");
    refuse_unknown(&permissions, table, &PERMISSION_KEYS)?;
    let declared = opt_strings(&permissions, table, "filesystem")?;
    let mut filesystem = Vec::with_capacity(declared.len());
    for (index, text) in declared.iter().enumerate() {
        let grant = Grant::parse(text)
            .map_err(|reason| permissions.invalid(&format!("filesystem[{index}]"), reason))?;
        filesystem.push(grant);
    }
    let network = opt_flag(&permissions, table, "network")?;
    let subprocess = opt_flag(&permissions, table, "subprocess")?;
    let declared_ui = opt_strings(&permissions, table, "ui")?;
    let mut ui = Vec::with_capacity(declared_ui.len());
    for (index, text) in declared_ui.iter().enumerate() {
        let grant = UiGrant::parse(text)
            .map_err(|reason| permissions.invalid(&format!("ui[{index}]"), reason))?;
        ui.push(grant);
    }
    Ok(Permissions::new(
        filesystem,
        network.into(),
        subprocess.into(),
        ui,
    ))
}

/// Read `[cleanroom]` and resolve the cassette inside the skill directory.
fn read_cleanroom(
    ctx: &Ctx,
    root: &Table,
    directory: &Path,
) -> Result<Option<CassetteProof>, SkillError> {
    let Some(table) = optional_table(ctx, root, "cleanroom")? else {
        return Ok(None);
    };
    let cleanroom = Ctx::new(ctx.path, "cleanroom");
    refuse_unknown(&cleanroom, table, &CLEANROOM_KEYS)?;
    let text = string(&cleanroom, table, "cassette")?;
    let written = Path::new(&text);
    if written.is_absolute()
        || written
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(cleanroom.invalid(
            "cassette",
            format!(
                "`{text}` is not a path inside the skill directory; a cassette is a file the skill ships"
            ),
        ));
    }
    let resolved = resolve_cassette(directory, written).ok_or_else(|| {
        cleanroom.invalid(
            "cassette",
            format!(
                "`{text}` does not resolve to a file inside {}; a clean-room proof replays a cassette the skill ships",
                directory.display()
            ),
        )
    })?;
    Ok(Some(CassetteProof::new(resolved)))
}

/// The file a cassette path names inside `directory`, after symlink resolution.
fn resolve_cassette(directory: &Path, written: &Path) -> Option<PathBuf> {
    let root = fs::canonicalize(directory).ok()?;
    let resolved = fs::canonicalize(directory.join(written)).ok()?;
    (resolved.starts_with(&root) && resolved.is_file()).then_some(resolved)
}

/// Refuse a `ui.inject` grant the skill cannot prove.
///
/// The grant is input injection into a named application. A declaration is not
/// a grant, but a declaration with no cassette has no cassette flow to replay,
/// and a skill that injects input is exactly the one the clean room exists for.
fn check_ui_proof(
    path: &Path,
    permissions: &Permissions,
    cleanroom: Option<&CassetteProof>,
) -> Result<(), SkillError> {
    if permissions.ui().is_empty() || cleanroom.is_some() {
        return Ok(());
    }
    Err(SkillError::Invalid {
        path: path.to_path_buf(),
        key: "permissions.ui".to_owned(),
        reason: "a `ui.inject` grant may inject input into an application, so the skill must declare the cassette flow it is proven against with `[cleanroom] cassette = \"...\"`"
            .to_owned(),
    })
}

/// Refuse a pure module that declares a capability it cannot use.
fn check_purity(
    path: &Path,
    python: Option<&Python>,
    permissions: &Permissions,
) -> Result<(), SkillError> {
    let pure = python.is_some_and(Python::pure);
    if pure && !permissions.is_empty() {
        return Err(SkillError::Invalid {
            path: path.to_path_buf(),
            key: "python.pure".to_owned(),
            reason: "a pure skill is JSON in, JSON out, with no host access, so `[permissions]` \
                     must declare nothing; set `pure = false` if the module needs the host"
                .to_owned(),
        });
    }
    Ok(())
}

/// Refuse an MCP server the declared permissions do not cover.
fn check_mcp_permissions(
    path: &Path,
    mcp: &[Declaration],
    permissions: &Permissions,
) -> Result<(), SkillError> {
    for (index, server) in mcp.iter().enumerate() {
        let (needed, reason) = match server.transport() {
            Transport::Stdio => (
                permissions.subprocess(),
                "a `stdio` server is a process the harness spawns, so the skill must declare \
                 `permissions.subprocess = true`",
            ),
            Transport::Http => (
                permissions.network(),
                "an `http` server opens a socket, so the skill must declare \
                 `permissions.network = true`",
            ),
        };
        if !needed {
            return Err(SkillError::Invalid {
                path: path.to_path_buf(),
                key: format!("mcp[{index}].transport"),
                reason: reason.to_owned(),
            });
        }
    }
    Ok(())
}

/// The file a dotted module names inside `directory`, if it is inside at all.
///
/// Both sides are canonicalised, so a symlink that points out of the skill
/// directory is refused by the same check as a module that is simply absent: a
/// skill is vendored and pinned, and a link is not a vendored file.
fn resolve_module(directory: &Path, module: &str) -> Option<PathBuf> {
    let mut candidate = directory.to_path_buf();
    for segment in module.split('.') {
        candidate.push(segment);
    }
    candidate.set_extension("py");
    let root = fs::canonicalize(directory).ok()?;
    let resolved = fs::canonicalize(&candidate).ok()?;
    (resolved.starts_with(&root) && resolved.is_file()).then_some(resolved)
}

#[cfg(test)]
mod tests {
    use crate::replen_testkit::TempDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A document that validates, with the block under test appended.
    fn document(name: &str, body: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"Triage a failing build log and name the first actionable error.\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Read the log and report the first actionable error.\n\
             \"\"\"\n\
             {body}"
        )
    }

    /// One document written into its own skill directory.
    ///
    /// The directory is returned with the path because a [`TempDir`] removes
    /// itself when it is dropped, and the caller has to keep it alive until
    /// [`parse`] has read the file.
    fn written(name: &str, body: &str) -> Result<(TempDir, PathBuf), Box<dyn std::error::Error>> {
        let directory = TempDir::new(&format!("manifest-{name}"))?;
        let skill = directory.path().join("skills").join(name);
        std::fs::create_dir_all(&skill)?;
        let path = skill.join(MANIFEST);
        std::fs::write(&path, document(name, body))?;
        Ok((directory, path))
    }

    /// A server the declared permissions do not cover is refused at load.
    ///
    /// `check_mcp_permissions` is called from `parse`, and until this test
    /// nothing exercised it: a `stdio` server is a process the harness spawns
    /// and an `http` server opens a socket, so each needs the capability its
    /// own `[permissions]` table names. The refusal is the load-time half of
    /// the intersection - the caller's half is `mcp::Skill::effective_mcp`.
    #[test]
    fn skill_mcp_a_stdio_server_without_subprocess_is_refused() -> TestResult {
        let (_directory, path) = written(
            "triage",
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n",
        )?;
        let error = parse(&path, Layer::Workspace)
            .err()
            .ok_or("a `stdio` server installed without `subprocess`")?;
        assert_eq!(error.key(), Some("mcp[0].transport"));
        assert!(error.to_string().contains("subprocess"), "{error}");

        // The same declaration with the capability it needs installs.
        let (_directory, path) = written(
            "triage",
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             [permissions]\n\
             subprocess = true\n",
        )?;
        let skill = parse(&path, Layer::Workspace)?;
        assert_eq!(skill.mcp().len(), 1);
        Ok(())
    }

    /// The `http` half of the same rule: a socket needs `network = true`.
    #[test]
    fn skill_mcp_an_http_server_without_network_is_refused() -> TestResult {
        let (_directory, path) = written(
            "notes",
            "[[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n",
        )?;
        let error = parse(&path, Layer::Workspace)
            .err()
            .ok_or("an `http` server installed without `network`")?;
        assert_eq!(error.key(), Some("mcp[0].transport"));
        assert!(error.to_string().contains("network"), "{error}");

        let (_directory, path) = written(
            "notes",
            "[[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n\
             [permissions]\n\
             network = true\n",
        )?;
        let skill = parse(&path, Layer::Workspace)?;
        assert_eq!(skill.mcp().len(), 1);
        Ok(())
    }
}
