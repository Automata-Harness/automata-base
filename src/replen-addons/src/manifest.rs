//! One `addon.toml`, read strictly.
//!
//! An addon declares itself in `addon.toml`, inside its own directory:
//!
//! ```toml
//! id = "build-log-triage"
//! version = "0.1.0"
//! api = "1.0"
//! kind = "wasm"
//! entry = "component.wasm"
//! requires = ["core-tools"]
//! capabilities = ["tool:register", "plan:read"]
//! ```
//!
//! Seven keys, and every one of them is a fact the registry acts on:
//!
//! | key | what it decides |
//! |---|---|
//! | `id` | the addon's name, which must be the directory it sits in |
//! | `version` | what the lockfile pins, so a changed addon is a changed pin |
//! | `api` | which host API the addon targets; another version is another host |
//! | `kind` | how it is loaded: `config`, `wasm`, `mcp` or `client` |
//! | `entry` | the file that is the addon, inside its own directory |
//! | `requires` | the addons that must load first |
//! | `capabilities` | what it may ask the broker for |
//!
//! # What is refused, and why each one is not a warning
//!
//! - **An unknown key.** A manifest cannot smuggle a field a future version
//!   might interpret, and a typo cannot become a default. The refusal names the
//!   file and the key.
//! - **A capability outside [`Capability::ALL`].** This is the load failure the
//!   item exists for: an addon that asks for something this build does not
//!   know is an addon that would half-work, so it does not load at all.
//! - **An `entry` that is not a file inside the addon's own directory.** No
//!   absolute path, no `..`, and no symlink that resolves outside: an addon is
//!   vendored and pinned, and it may not reach code it does not ship (ADR-0003
//!   rule 3). This is also the whole of "no runtime code download": there is no
//!   key that could name a URL, and the entry must already be a file.
//! - **A `requires` naming the addon itself**, or naming one id twice. The
//!   registry refuses longer cycles; a one-element cycle is visible here.
//! - **An `api` this build does not speak.** A `major.minor` from another major
//!   is a host whose functions do not exist.
//! - **An `id` that is not a slug**, and an `id` that disagrees with the
//!   directory: discovery reads `addons/<id>/addon.toml` under the marker, so
//!   the two spellings are one fact and are checked to be one fact.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::replen_core::Version;
use toml::{Table, Value};

use crate::replen_addons::capability::Capability;
use crate::replen_addons::error::AddonError;
use crate::replen_addons::sha256::Digest;

/// The file an addon declares itself in.
pub const MANIFEST: &str = "addon.toml";

/// The addon API version this build speaks.
///
/// Checked against every manifest's `api`, because a host function set is a
/// protocol: an addon written for another major is one whose calls land
/// nowhere.
pub const API: Version = Version::new(1, 0);

/// The keys a manifest may have, in the order the documentation lists them.
const KEYS: [&str; 7] = [
    "id",
    "version",
    "api",
    "kind",
    "entry",
    "requires",
    "capabilities",
];

/// How an addon is loaded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Kind {
    /// Settings: a TOML fragment the config resolver layers.
    Config,
    /// A WebAssembly component, loaded by the component host (`X7.3`).
    Wasm,
    /// An MCP server the harness connects to.
    Mcp,
    /// A client that speaks the daemon protocol.
    Client,
}

impl Kind {
    /// Every kind, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Config, Self::Wasm, Self::Mcp, Self::Client];

    /// The text a manifest writes.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Wasm => "wasm",
            Self::Mcp => "mcp",
            Self::Client => "client",
        }
    }

    /// Read a tag back.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "config" => Some(Self::Config),
            "wasm" => Some(Self::Wasm),
            "mcp" => Some(Self::Mcp),
            "client" => Some(Self::Client),
            _ => None,
        }
    }
}

impl core::fmt::Display for Kind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// An addon's declared name: a slug, and the directory it sits in.
///
/// The type is `AddonName` rather than `AddonId` on purpose. `crate::replen_core::AddonId`
/// is the minted runtime identifier - `addon_` and a base32 body - which is a
/// different fact about a different thing; two types called `AddonId` in one
/// workspace would be a trap for whoever writes the third one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct AddonName(String);

/// The longest addon name, matching the graph's slug limit.
pub const MAX_NAME: usize = 64;

impl AddonName {
    /// Read a name, refusing anything that is not a slug.
    ///
    /// Lowercase ASCII letters, digits, `-` and `_`, starting with a lowercase
    /// letter. Compared exactly, so `Build-Log` is refused rather than folded
    /// onto `build-log`: a name that silently changes spelling is not a name.
    ///
    /// # Errors
    ///
    /// Returns the rule `text` broke when it is not a slug: it is empty, longer
    /// than [`MAX_NAME`], does not start with a lowercase letter, or carries a
    /// byte outside lowercase letters, digits, `-` and `_`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut bytes = text.bytes();
        let starts_well = bytes.next().is_some_and(|byte| byte.is_ascii_lowercase());
        let rest_well = bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        });
        if text.is_empty() || text.len() > MAX_NAME || !starts_well || !rest_well {
            return Err(format!(
                "`{text}` is not an addon name; a name is lowercase ASCII letters, digits, `-` \
                 and `_`, starts with a letter, and is at most {MAX_NAME} characters"
            ));
        }
        Ok(Self(text.to_owned()))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for AddonName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One addon as its manifest declares it, sealed with the digest of its bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Manifest {
    id: AddonName,
    version: String,
    api: Version,
    kind: Kind,
    entry: String,
    requires: Vec<AddonName>,
    capabilities: Vec<Capability>,
    digest: Digest,
    path: PathBuf,
}

impl Manifest {
    /// Read the manifest at `path`, and hash it with the entry it names.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Read`] when the file cannot be read, and every
    /// refusal [`Manifest::parse`] makes for the bytes it read.
    pub fn load(path: &Path) -> Result<Self, AddonError> {
        let text = fs::read_to_string(path).map_err(|source| AddonError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(path, &text)
    }

    /// Read a manifest already in memory, with the entry read from beside it.
    ///
    /// The entry is the only thing this touches on disk, and it is read only
    /// after every key has been accepted - so a malformed manifest is refused
    /// by file and key without the filesystem being consulted at all.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Syntax`] when `text` is not TOML, and
    /// [`AddonError::Invalid`] for an unknown key; a missing or mistyped `id`,
    /// `version`, `api`, `kind` or `entry`; a mistyped `requires` or
    /// `capabilities`; an id that is not a slug; a version that is not
    /// `major.minor.patch`; an `api` that is not `major.minor`; and a duplicate
    /// or self-referential requirement or capability. It returns
    /// [`AddonError::Api`] when `api` names another major or a newer minor than
    /// this build speaks, and [`AddonError::UnknownCapability`] when a
    /// capability is not one this build knows. Once every key is accepted,
    /// [`AddonError::Entry`] refuses an entry that is not a relative path to a
    /// file inside the addon's directory, and [`AddonError::Read`] refuses a
    /// directory or entry that cannot be canonicalized or read.
    pub fn parse(path: &Path, text: &str) -> Result<Self, AddonError> {
        let table = text.parse::<Table>().map_err(|error| AddonError::Syntax {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let ctx = Ctx::new(path);
        ctx.refuse_unknown(&table, &KEYS)?;

        let id = AddonName::parse(&ctx.string(&table, "id")?)
            .map_err(|reason| ctx.invalid("id", reason))?;
        let version = ctx.string(&table, "version")?;
        check_version(&ctx, &version)?;
        let api = read_api(&ctx, &table)?;
        let kind = read_kind(&ctx, &table)?;
        let entry = ctx.string(&table, "entry")?;
        let requires = read_requires(&ctx, &table, &id)?;
        let capabilities = read_capabilities(&ctx, &table, &id)?;

        let directory = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        let entry_bytes = read_entry(&ctx, &directory, &entry)?;
        let digest = Digest::of_addon(text.as_bytes(), &entry_bytes);

        Ok(Self {
            id,
            version,
            api,
            kind,
            entry,
            requires,
            capabilities,
            digest,
            path: path.to_path_buf(),
        })
    }

    /// The name, which is the directory it was read from.
    #[must_use]
    pub const fn id(&self) -> &AddonName {
        &self.id
    }

    /// The version the lockfile pins.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The addon API version it targets.
    #[must_use]
    pub const fn api(&self) -> Version {
        self.api
    }

    /// How it is loaded.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The file that is the addon, relative to its own directory.
    #[must_use]
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// The addons that must load first.
    #[must_use]
    pub fn requires(&self) -> &[AddonName] {
        &self.requires
    }

    /// What it may ask the broker for.
    #[must_use]
    pub fn capabilities(&self) -> &[Capability] {
        &self.capabilities
    }

    /// Whether the manifest declares `capability`.
    #[must_use]
    pub fn grants(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// The pin of its bytes.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// The file it was read from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A manifest and the key its refusals are reported under.
struct Ctx<'a> {
    path: &'a Path,
}

impl<'a> Ctx<'a> {
    const fn new(path: &'a Path) -> Self {
        Self { path }
    }

    fn invalid(&self, key: &str, reason: impl Into<String>) -> AddonError {
        AddonError::Invalid {
            path: self.path.to_path_buf(),
            key: key.to_owned(),
            reason: reason.into(),
        }
    }

    /// Refuse a key the manifest does not define.
    fn refuse_unknown(&self, table: &Table, allowed: &[&str]) -> Result<(), AddonError> {
        for key in table.keys() {
            if allowed.contains(&key.as_str()) {
                continue;
            }
            return Err(self.invalid(
                key,
                format!(
                    "it is not a key a manifest declares; the keys are {}",
                    allowed.join(", ")
                ),
            ));
        }
        Ok(())
    }

    /// A required string.
    fn string(&self, table: &Table, key: &str) -> Result<String, AddonError> {
        match table.get(key) {
            Some(Value::String(text)) => Ok(text.clone()),
            Some(other) => Err(self.invalid(
                key,
                format!("it is {}; it must be a string", describe(other)),
            )),
            None => Err(self.invalid(key, "it is required")),
        }
    }

    /// An optional array of strings.
    fn strings(&self, table: &Table, key: &str) -> Result<Vec<String>, AddonError> {
        match table.get(key) {
            Some(Value::Array(items)) => {
                let mut strings = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    match item {
                        Value::String(text) => strings.push(text.clone()),
                        other => {
                            return Err(self.invalid(
                                &format!("{key}[{index}]"),
                                format!("it is {}; it must be a string", describe(other)),
                            ));
                        }
                    }
                }
                Ok(strings)
            }
            Some(other) => Err(self.invalid(
                key,
                format!("it is {}; it must be an array of strings", describe(other)),
            )),
            None => Ok(Vec::new()),
        }
    }
}

/// The name a value has, for a type refusal that says what was found.
const fn describe(value: &Value) -> &'static str {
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

/// Check `major.minor.patch`, with an optional pre-release or build suffix.
fn check_version(ctx: &Ctx, text: &str) -> Result<(), AddonError> {
    version_shape(text).map_err(|reason| ctx.invalid("version", reason))
}

/// The version rule, shared with the lockfile.
///
/// A pin carries a version too, and a pin whose version is `one` is as
/// malformed as a manifest that says so; the rule lives once so the two cannot
/// disagree about what a version is.
pub(crate) fn version_shape(text: &str) -> Result<(), String> {
    let (core, suffix) = text
        .find(['-', '+'])
        .map_or((text, None), |at| (&text[..at], Some(&text[at + 1..])));
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!(
            "`{text}` is not a version; a version is `major.minor.patch`, as in `0.1.0`"
        ));
    }
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || !suffix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    {
        return Err(format!(
            "`{text}` has a suffix that is not a pre-release or build tag"
        ));
    }
    Ok(())
}

/// Read `api` and check it against [`API`].
fn read_api(ctx: &Ctx, table: &Table) -> Result<Version, AddonError> {
    let text = ctx.string(table, "api")?;
    let version = Version::parse(&text)
        .map_err(|_| ctx.invalid("api", format!("`{text}` is not `major.minor`")))?;
    version.check(API).map_err(|_| AddonError::Api {
        path: ctx.path.to_path_buf(),
        found: version,
        supported: API,
    })?;
    Ok(version)
}

/// Read `kind`.
fn read_kind(ctx: &Ctx, table: &Table) -> Result<Kind, AddonError> {
    let text = ctx.string(table, "kind")?;
    Kind::parse(&text).ok_or_else(|| {
        ctx.invalid(
            "kind",
            format!(
                "`{text}` is not an addon kind; the kinds are {}",
                Kind::ALL
                    .iter()
                    .map(|kind| kind.tag())
                    .collect::<Vec<&str>>()
                    .join(", ")
            ),
        )
    })
}

/// Read `requires`, refusing a self-reference and a repeated id.
fn read_requires(ctx: &Ctx, table: &Table, id: &AddonName) -> Result<Vec<AddonName>, AddonError> {
    let mut requires = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, text) in ctx.strings(table, "requires")?.into_iter().enumerate() {
        let name = AddonName::parse(&text)
            .map_err(|reason| ctx.invalid(&format!("requires[{index}]"), reason))?;
        if &name == id {
            return Err(ctx.invalid(
                &format!("requires[{index}]"),
                "it names the addon itself, which is a cycle of one",
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(ctx.invalid(
                &format!("requires[{index}]"),
                format!("`{name}` is required twice; a requirement is a set"),
            ));
        }
        requires.push(name);
    }
    Ok(requires)
}

/// Read `capabilities`, refusing a spelling this build does not know.
fn read_capabilities(
    ctx: &Ctx,
    table: &Table,
    id: &AddonName,
) -> Result<Vec<Capability>, AddonError> {
    let mut capabilities = Vec::new();
    for (index, text) in ctx.strings(table, "capabilities")?.into_iter().enumerate() {
        let capability = Capability::parse(&text).ok_or_else(|| AddonError::UnknownCapability {
            addon: id.to_string(),
            capability: text.clone(),
            path: ctx.path.to_path_buf(),
        })?;
        if capabilities.contains(&capability) {
            return Err(ctx.invalid(
                &format!("capabilities[{index}]"),
                format!("`{capability}` is declared twice; a capability list is a set"),
            ));
        }
        capabilities.push(capability);
    }
    Ok(capabilities)
}

/// Read the entry file, which must be a file inside the addon's own directory.
fn read_entry(ctx: &Ctx, directory: &Path, entry: &str) -> Result<Vec<u8>, AddonError> {
    let relative = Path::new(entry);
    let only_normal = !entry.is_empty()
        && relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !only_normal {
        return Err(AddonError::Entry {
            path: ctx.path.to_path_buf(),
            entry: entry.to_owned(),
            reason: String::from(
                "is not a path inside the addon's own directory; an entry is relative, with no \
                 `..` and no leading `/`, because an addon is vendored and may not reach code it \
                 does not ship",
            ),
        });
    }

    let candidate = directory.join(relative);
    if !candidate.is_file() {
        return Err(AddonError::Entry {
            path: ctx.path.to_path_buf(),
            entry: entry.to_owned(),
            reason: format!(
                "is not a file beside the manifest; an addon's entry ships with it, because no \
                 layer may fetch code at run time (found no file at {})",
                candidate.display()
            ),
        });
    }

    // A symlink can name a file inside the directory and resolve outside it, so
    // the comparison is made on the resolved paths and not on the spelling.
    let root = fs::canonicalize(directory).map_err(|source| AddonError::Read {
        path: directory.to_path_buf(),
        source,
    })?;
    let resolved = fs::canonicalize(&candidate).map_err(|source| AddonError::Read {
        path: candidate.clone(),
        source,
    })?;
    if !resolved.starts_with(&root) {
        return Err(AddonError::Entry {
            path: ctx.path.to_path_buf(),
            entry: entry.to_owned(),
            reason: format!(
                "resolves to {} which is outside the addon's directory",
                resolved.display()
            ),
        });
    }

    fs::read(&resolved).map_err(|source| AddonError::Read {
        path: resolved,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::{AddonName, Kind, MAX_NAME, Manifest};
    use crate::replen_addons::capability::Capability;
    use crate::replen_addons::error::AddonError;
    use crate::replen_core::Version;
    use std::path::Path;

    /// A manifest document with one line a test can replace.
    fn document(capabilities: &str) -> String {
        format!(
            "id = \"build-log-triage\"\n\
             version = \"0.1.0\"\n\
             api = \"1.0\"\n\
             kind = \"wasm\"\n\
             entry = \"component.wasm\"\n\
             requires = [\"core-tools\"]\n\
             capabilities = {capabilities}\n"
        )
    }

    /// A path no test creates: a malformed manifest is refused before the entry
    /// is looked for, so the filesystem is never consulted.
    fn absent() -> std::path::PathBuf {
        Path::new("/tmp/opencode/replen-addons-no-such-directory/addon.toml").to_path_buf()
    }

    #[test]
    fn an_unknown_key_is_refused_by_file_and_key() {
        let text = format!("colour = \"red\"\n{}", document("[]"));
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error @ AddonError::Invalid { .. }) => error.to_string(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(message.contains("addon.toml"), "{message}");
        assert!(message.contains("key `colour`"), "{message}");
    }

    #[test]
    fn an_unknown_capability_names_the_addon_and_the_capability() {
        let error = Manifest::parse(&absent(), &document("[\"plan:reed\"]"));
        let message = match error {
            Err(error @ AddonError::UnknownCapability { .. }) => error.to_string(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(message.contains("addon `build-log-triage`"), "{message}");
        assert!(message.contains("`plan:reed`"), "{message}");
        assert!(message.contains("plan:read"), "{message}");
    }

    #[test]
    fn a_missing_key_is_refused_by_name() {
        for (key, text) in [
            (
                "id",
                document("[]").replace("id = \"build-log-triage\"\n", ""),
            ),
            (
                "version",
                document("[]").replace("version = \"0.1.0\"\n", ""),
            ),
            ("api", document("[]").replace("api = \"1.0\"\n", "")),
            ("kind", document("[]").replace("kind = \"wasm\"\n", "")),
            (
                "entry",
                document("[]").replace("entry = \"component.wasm\"\n", ""),
            ),
        ] {
            let error = Manifest::parse(&absent(), &text);
            let message = match error {
                Err(error) => error.to_string(),
                Ok(_) => panic!("a manifest with no `{key}` was accepted"),
            };
            assert!(message.contains(&format!("key `{key}`")), "{message}");
        }
    }

    #[test]
    fn a_wrong_type_is_refused_with_what_was_found() {
        let error = Manifest::parse(&absent(), &document("\"plan:read\""));
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a string where a list belongs was accepted"),
        };
        assert!(message.contains("key `capabilities`"), "{message}");
        assert!(message.contains("it is a string"), "{message}");
    }

    #[test]
    fn an_api_from_another_major_is_refused() {
        let text = document("[]").replace("api = \"1.0\"", "api = \"2.0\"");
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error @ AddonError::Api { .. }) => error.to_string(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(message.contains("addon API 2.0"), "{message}");
        assert!(message.contains("1.0"), "{message}");
    }

    #[test]
    fn a_kind_outside_the_four_is_refused() {
        let text = document("[]").replace("kind = \"wasm\"", "kind = \"python\"");
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an unknown kind was accepted"),
        };
        assert!(message.contains("key `kind`"), "{message}");
        assert!(message.contains("`python`"), "{message}");
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.tag()), Some(*kind));
        }
    }

    #[test]
    fn a_version_that_is_not_three_numbers_is_refused() {
        for version in ["1", "1.0", "1.0.0.0", "1.0.x", ""] {
            let text =
                document("[]").replace("version = \"0.1.0\"", &format!("version = \"{version}\""));
            assert!(
                Manifest::parse(&absent(), &text).is_err(),
                "`{version}` was accepted"
            );
        }
        let text = document("[]").replace("version = \"0.1.0\"", "version = \"1.0.0-rc.1\"");
        assert!(Manifest::parse(&absent(), &text).is_err());
    }

    #[test]
    fn an_entry_outside_the_directory_is_refused() {
        for entry in ["../component.wasm", "/etc/passwd", "", "./component.wasm"] {
            let text = document("[]").replace(
                "entry = \"component.wasm\"",
                &format!("entry = \"{entry}\""),
            );
            let error = Manifest::parse(&absent(), &text);
            let message = match error {
                Err(error @ AddonError::Entry { .. }) => error.to_string(),
                other => panic!("`{entry}` gave {other:?}"),
            };
            assert!(message.contains("key `entry`"), "{message}");
        }
    }

    #[test]
    fn an_entry_that_is_not_a_file_is_refused() {
        let text = document("[]");
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error @ AddonError::Entry { .. }) => error.to_string(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(message.contains("component.wasm"), "{message}");
        assert!(
            message.contains("no layer may fetch code at run time"),
            "{message}"
        );
    }

    #[test]
    fn a_requirement_of_itself_is_refused() {
        let text = document("[]").replace(
            "requires = [\"core-tools\"]",
            "requires = [\"build-log-triage\"]",
        );
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a self-requirement was accepted"),
        };
        assert!(message.contains("requires[0]"), "{message}");
        assert!(message.contains("itself"), "{message}");
    }

    #[test]
    fn a_repeated_requirement_or_capability_is_refused() {
        let text = document("[\"plan:read\", \"plan:read\"]");
        let error = Manifest::parse(&absent(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a repeated capability was accepted"),
        };
        assert!(message.contains("capabilities[1]"), "{message}");

        let text = document("[]").replace(
            "requires = [\"core-tools\"]",
            "requires = [\"core-tools\", \"core-tools\"]",
        );
        assert!(Manifest::parse(&absent(), &text).is_err());
    }

    #[test]
    fn a_name_that_is_not_a_slug_is_refused() {
        for name in ["Build-Log", "", "-x", "a b", &"a".repeat(MAX_NAME + 1)] {
            assert!(AddonName::parse(name).is_err(), "`{name}` was accepted");
        }
        for name in ["a", "build-log", "build_log", "a1"] {
            assert!(AddonName::parse(name).is_ok(), "`{name}` was refused");
        }
    }

    #[test]
    fn the_capability_list_is_a_set_of_known_capabilities() {
        let text = document("[\"plan:read\", \"tool:register\"]");
        // The entry is absent, so the refusal is the entry and not the list:
        // what this test holds is that the list itself parsed.
        match Manifest::parse(&absent(), &text) {
            Err(AddonError::Entry { .. }) => {}
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(Capability::parse("plan:read"), Some(Capability::PlanRead));
        assert_eq!(Version::parse("1.0"), Ok(super::API));
    }
}
