//! The SEP-2640 surface: a skill as an MCP client sees it.
//!
//! `SPEC.md` 8 keeps an MCP adapter on every absorbed surface so an external
//! client still works, and ADR-0004 rule 3 says the Markdown that client reads
//! is **rendered in memory** from the parsed `SKILL.toml` - never read from
//! disk, never written to it. This module is that adapter for the skills
//! catalog: the two list/read payloads, the renderer behind the second, and the
//! one optional method a host may advertise.
//!
//! # The surface, and where each part lands
//!
//! | method | here | answers |
//! |---|---|---|
//! | `skills/list` | [`Adapter::list`] | one [`Listing`] per installed skill: its name and its one-sentence description |
//! | `skills/get` | [`Adapter::get`] | one [`Document`]: the name, the description, and the rendered Markdown |
//! | `resources/read` of `skill://<name>/SKILL.md` | [`Adapter::read`] | the same [`Document`], built at request time |
//! | `resources/read` of `skill://<name>/<file>` | [`Adapter::read`] | a [`crate::replen_skills::Resource`]: the vetted path the host reads |
//! | `resources/directory/read` | [`Adapter::directory`] | every file of one skill, and its URI |
//!
//! Everything here answers from the one [`Catalog`]. Nothing discovers a second
//! catalog, and nothing parses a second file: the listing is
//! [`Catalog::list`] projected to the two fields an MCP client is given, and the
//! document is a pure function of the [`Skill`] the catalog already holds.
//!
//! # What is not here, and why
//!
//! - **The frame.** JSON-RPC framing, the handshake and the transport are
//!   `replen-mcp`'s (X7.6), which is also where the `skills/list`, `skills/get` and
//!   `skill://` methods are spelled. This crate has no census edge to that one,
//!   and a second framer here would be a second protocol.
//! - **The bytes of a stored file.** A resource is carried as a
//!   [`crate::replen_skills::Resource`] - a path, no content - which is
//!   [`crate::replen_skills::activate::resources`]'s decision and stays it. The host that
//!   serves the bytes owns the size bound and the containment question for the
//!   read it performs; this module owns which paths a URI may name.
//! - **A YAML library.** A `toml` and a `serde` are dependencies of this crate
//!   and a YAML parser is not. The frontmatter is therefore written in exactly
//!   one YAML form - a double-quoted scalar, whose escapes are complete - so the
//!   question "is this valid" has one answer instead of one answer per value.
//!
//! # The render is a pure function
//!
//! [`render`] reads the name, the description and the instructions and writes a
//! string. It reads no file, calls no clock and consults no map, so the same
//! declaration renders the same bytes on every call - which is what lets a
//! client cache a document (ADR-0004, "the MCP adapter owns a renderer whose
//! output must be byte-stable for a given input"). The frontmatter carries
//! `name` and `description` from the TOML, `generated: true`, and a comment
//! saying where the file came from; the body is the instructions.
//!
//! A rendered document says it is generated in two ways because it has two
//! readers: `generated: true` is the machine-readable note, and the comment is
//! the one a person sees when they open the text. Neither is a field the TOML
//! declares, so neither can disagree with a declaration.
//!
//! # `resources/directory/read` is optional, and its flag is the truth
//!
//! Enumerating a skill's files is not one of MCP's core methods, so it is behind
//! [`Capabilities`]: with the flag off, [`Adapter::directory`] is a typed
//! refusal and [`Capabilities::advertised`] names nothing. With it on, the method
//! answers and the name is advertised. That is the protocol rule this crate was
//! given - a host never advertises a flag it does not implement - made a
//! property of one value rather than of two edits that have to agree.
//!
//! Reading a URI that names a skill file is core, and is not gated: a client
//! that knows `skill://triage/references/guide.md` - because it read the
//! directory when the method was on, or because the skill's own instructions
//! name it - may read it. The optional method is the enumeration, not the read.
//!
//! # There is no write path
//!
//! No function in this module opens a file for writing, creates a directory,
//! or renames anything: a stored file is carried as a path and never touched,
//! and `SKILL.md` exists only as the string [`render`] returns. The test
//! `sep2640_reading_a_skill_leaves_its_directory_byte_for_byte_unchanged` walks
//! the skill directory before and after a full list/get/directory/read cycle and
//! compares every path and every byte, and asserts no `SKILL.md` is there
//! either time.
//!
//! # Two names that look alike
//!
//! [`Capabilities`] is the `initialize` capability set of this surface.
//! [`crate::replen_skills::Capability`] is a permission a declared server needs from whoever
//! runs it. They are different facts about different things and only the
//! spelling is close.

use core::fmt;
use std::fmt::Write as _;
use std::path::{Component, Path};

use crate::replen_skills::activate::{Resource, ResourceError, resources};
use crate::replen_skills::catalog::Catalog;
use crate::replen_skills::schema::Skill;

/// The scheme a skill is addressed by: `skill://<name>/<file>`.
pub const SKILL_URI: &str = "skill://";

/// The one file name that is rendered rather than stored.
pub const SKILL_FILE: &str = "SKILL.md";

/// One skill, as `skills/list` names it.
///
/// The two fields are the whole always-present view: a description is one line
/// and one sentence by [`crate::replen_skills::manifest`]'s rule, so a hundred installed skills
/// cost a hundred short entries rather than a hundred documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    name: String,
    description: String,
}

impl Listing {
    /// The name the client reads the skill by, a slug.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The one sentence that says what the skill is for.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

/// One skill, read: what `skills/get` carries and what a `SKILL.md` resource
/// returns.
///
/// The document is the rendered Markdown string. It is not a file, and the type
/// has no path: there is nothing here for a caller to open, and nothing for a
/// caller to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    name: String,
    description: String,
    markdown: String,
}

impl Document {
    /// The skill's name, as the declaration spells it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The skill's description, as the declaration spells it.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The rendered Markdown, frontmatter included.
    #[must_use]
    pub fn markdown(&self) -> &str {
        &self.markdown
    }
}

/// What one `skill://` URI reads as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// `SKILL.md`: the document [`render`] produced for this request.
    Rendered(Document),
    /// A file the skill ships under `references/` or `assets/`.
    ///
    /// The type carries the path and no bytes; the host reads it.
    Stored(Resource),
}

impl Content {
    /// The document, when the URI named `SKILL.md`.
    #[must_use]
    pub const fn document(&self) -> Option<&Document> {
        match self {
            Self::Rendered(document) => Some(document),
            Self::Stored(_) => None,
        }
    }

    /// The stored file, when the URI named one.
    #[must_use]
    pub const fn resource(&self) -> Option<&Resource> {
        match self {
            Self::Rendered(_) => None,
            Self::Stored(resource) => Some(resource),
        }
    }

    /// Whether the answer was rendered rather than read.
    #[must_use]
    pub const fn is_rendered(&self) -> bool {
        matches!(self, Self::Rendered(_))
    }
}

/// One file of one skill, and the URI that names it.
///
/// It is what [`Adapter::directory`] lists. A [`SkillFile`] holds its
/// [`Content`] because the two answers - "which files does this skill have" and
/// "what does this URI read as" - are one lookup, and a second one here would be
/// a second place the URI is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFile {
    uri: String,
    content: Content,
}

impl SkillFile {
    /// The URI a client reads this file by.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// What the URI reads as.
    #[must_use]
    pub const fn content(&self) -> &Content {
        &self.content
    }
}

/// The optional methods this surface advertises.
///
/// Empty by default: an adapter that has been given nothing offers MCP's core
/// methods and no extension, and [`Capabilities::advertised`] names none. A host
/// that wants the directory method turns it on with
/// [`Capabilities::with_directory_read`], and the advertisement and the method
/// move together because they read the same field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    directory_read: bool,
}

impl Capabilities {
    /// The name the optional directory method is advertised under.
    pub const DIRECTORY_READ: &'static str = "resources/directory/read";

    /// The same set with `resources/directory/read` enabled.
    #[must_use]
    pub const fn with_directory_read(mut self) -> Self {
        self.directory_read = true;
        self
    }

    /// Whether the optional directory method is offered.
    #[must_use]
    pub const fn directory_read(self) -> bool {
        self.directory_read
    }

    /// The method names this surface advertises, in a fixed order.
    ///
    /// It is the list a host renders into `initialize`'s `capabilities` object,
    /// and it is empty when nothing optional is on. A name appears here exactly
    /// when [`Adapter::directory`] will answer it: both read
    /// [`Capabilities::directory_read`], so a client is never told about a
    /// method that refuses and never left to guess at one that works.
    #[must_use]
    pub fn advertised(self) -> Vec<&'static str> {
        let mut advertised = Vec::new();
        if self.directory_read {
            advertised.push(Self::DIRECTORY_READ);
        }
        advertised
    }
}

/// Why a skill, or one of its files, could not be served.
///
/// The variants are the four facts a client can act on: there is no such skill,
/// the URI is not one this surface defines, the URI names a file the skill does
/// not have, and the host did not enable the method. [`Self::Resources`] is the
/// fifth, and it is a listing rather than an answer: the skill's own
/// `references/` or `assets/` directory could not be walked, which is
/// [`ResourceError`]'s refusal carried unchanged so that a client that reads the
/// scheme's rules sees the same reason [`crate::replen_skills::activate::resources`] gave.
#[derive(Debug)]
pub enum SepError {
    /// No installed skill carries the name.
    Unknown {
        /// The name that was asked for.
        name: String,
    },
    /// The URI is not `skill://<name>/<file>`.
    Malformed {
        /// The URI that was refused.
        uri: String,
    },
    /// The URI is well formed and names a file this skill does not have.
    UnknownResource {
        /// The URI that was refused.
        uri: String,
    },
    /// The method is optional and the host did not enable it.
    NotAdvertised {
        /// The capability name, as [`Capabilities::advertised`] would spell it.
        capability: &'static str,
    },
    /// The skill's resource directory could not be listed.
    Resources(ResourceError),
    /// A resource's path cannot be spelled as URI segments.
    ///
    /// A file name that is not UTF-8 has no URI, and the listing refuses rather
    /// than skipping it: a listing that silently omits a file disagrees with the
    /// tree it describes.
    Unaddressable {
        /// The path that cannot be addressed.
        path: std::path::PathBuf,
    },
}

impl fmt::Display for SepError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { name } => write!(formatter, "`{name}` is not an installed skill"),
            Self::Malformed { uri } => {
                write!(formatter, "`{uri}` is not `{SKILL_URI}<name>/<file>`")
            }
            Self::UnknownResource { uri } => {
                write!(formatter, "`{uri}` is not a file of an installed skill")
            }
            Self::NotAdvertised { capability } => write!(
                formatter,
                "the adapter does not advertise `{capability}`, so a client may not call it"
            ),
            Self::Resources(error) => {
                write!(formatter, "the skill's files could not be listed: {error}")
            }
            Self::Unaddressable { path } => write!(
                formatter,
                "the resource {} has a name a URI cannot carry, so a client cannot address it",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SepError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Resources(error) => Some(error),
            Self::Unknown { .. }
            | Self::Malformed { .. }
            | Self::UnknownResource { .. }
            | Self::NotAdvertised { .. }
            | Self::Unaddressable { .. } => None,
        }
    }
}

/// The SEP-2640 surface over one catalog.
///
/// It borrows the catalog rather than copying it, so a skill a client reads is
/// the declaration the catalog installed and not a second parse that could
/// drift. Nothing here mutates the catalog, and nothing here can: the borrow is
/// shared, which is the structural half of "a client reading a skill cannot
/// change it".
#[derive(Debug)]
pub struct Adapter<'a> {
    catalog: &'a Catalog,
    capabilities: Capabilities,
}

impl<'a> Adapter<'a> {
    /// The surface over `catalog`, with no optional method advertised.
    #[must_use]
    pub fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            capabilities: Capabilities::default(),
        }
    }

    /// The same surface with the optional methods `capabilities` names.
    #[must_use]
    pub const fn with_capabilities(catalog: &'a Catalog, capabilities: Capabilities) -> Self {
        Self {
            catalog,
            capabilities,
        }
    }

    /// The capability set this surface advertises.
    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// Every installed skill, as `skills/list` names it.
    ///
    /// The order is [`Catalog::list`]'s, which is the installed names sorted, so
    /// two answers to the same question are the same answer bytes.
    #[must_use]
    pub fn list(&self) -> Vec<Listing> {
        self.catalog
            .list()
            .into_iter()
            .map(|skill| Listing {
                name: skill.name().as_str().to_owned(),
                description: skill.description().to_owned(),
            })
            .collect()
    }

    /// One skill, rendered: what `skills/get` answers.
    ///
    /// # Errors
    ///
    /// [`SepError::Unknown`] when no installed skill carries the name.
    pub fn get(&self, name: &str) -> Result<Document, SepError> {
        Ok(Self::document(self.show(name)?))
    }

    /// Every file of one skill, and the URI that names each.
    ///
    /// This is the optional method. It is a [`SepError::NotAdvertised`] refusal
    /// while [`Capabilities::directory_read`] is false, and it is the only
    /// function in the module that asks the flag anything: the advertisement
    /// reads the same field, so the two cannot disagree.
    ///
    /// The rendered `SKILL.md` comes first and the stored files follow in
    /// [`crate::replen_skills::activate::resources`]'s order, which is their relative path
    /// sorted, so the listing is deterministic without a second sort here.
    ///
    /// # Errors
    ///
    /// [`SepError::NotAdvertised`] when the capability is off,
    /// [`SepError::Unknown`] when no installed skill carries the name,
    /// [`SepError::Resources`] when the skill's resource directory could not be
    /// walked, and [`SepError::Unaddressable`] when a resource's name has no URI.
    pub fn directory(&self, name: &str) -> Result<Vec<SkillFile>, SepError> {
        if !self.capabilities.directory_read() {
            return Err(SepError::NotAdvertised {
                capability: Capabilities::DIRECTORY_READ,
            });
        }
        let skill = self.show(name)?;
        Self::listing(skill)
    }

    /// What one `skill://` URI reads as.
    ///
    /// `SKILL.md` is rendered at request time from the declaration this call
    /// looked up; every other file is found among the skill's vetted resources
    /// and returned as a path. Nothing is written, and no `SKILL.md` has to exist
    /// anywhere for the first answer to be possible.
    ///
    /// The rendered answer never walks the resource directories: the document is
    /// a function of the declaration, so a `references/` the host cannot list -
    /// a symlink that leaves the skill, a directory that cannot be read - cannot
    /// take `SKILL.md` with it. A stored-file read does walk them, because the
    /// question it answers is which files the skill has.
    ///
    /// # Errors
    ///
    /// [`SepError::Malformed`] when the URI is not under [`SKILL_URI`],
    /// [`SepError::Unknown`] when it names no installed skill,
    /// [`SepError::UnknownResource`] when it names a file that skill does not
    /// have, and the same two listing refusals [`Adapter::directory`] gives.
    pub fn read(&self, uri: &str) -> Result<Content, SepError> {
        let Some((name, file)) = split(uri) else {
            return Err(SepError::Malformed {
                uri: uri.to_owned(),
            });
        };
        let skill = self.show(name)?;
        if file == SKILL_FILE {
            return Ok(Content::Rendered(Self::document(skill)));
        }
        for resource in Self::files(skill)? {
            if resource.uri == uri {
                return Ok(resource.content);
            }
        }
        Err(SepError::UnknownResource {
            uri: uri.to_owned(),
        })
    }

    /// The installed skill with that name.
    fn show(&self, name: &str) -> Result<&'a Skill, SepError> {
        self.catalog.show(name).ok_or_else(|| SepError::Unknown {
            name: name.to_owned(),
        })
    }

    /// One skill's rendered document, without touching its directory.
    fn document(skill: &Skill) -> Document {
        Document {
            name: skill.name().as_str().to_owned(),
            description: skill.description().to_owned(),
            markdown: render(skill),
        }
    }

    /// Every stored file one skill serves, already vetted by `resources`.
    fn files(skill: &Skill) -> Result<Vec<SkillFile>, SepError> {
        let name = skill.name().as_str();
        let mut files = Vec::new();
        for resource in resources(skill).map_err(SepError::Resources)? {
            let path = uri_path(resource.relative()).ok_or_else(|| SepError::Unaddressable {
                path: resource.relative().to_path_buf(),
            })?;
            files.push(SkillFile {
                uri: format!("{SKILL_URI}{name}/{path}"),
                content: Content::Stored(resource),
            });
        }
        Ok(files)
    }

    /// Every file one skill serves: the rendered `SKILL.md`, then its resources.
    fn listing(skill: &Skill) -> Result<Vec<SkillFile>, SepError> {
        let mut files = Self::files(skill)?;
        files.insert(
            0,
            SkillFile {
                uri: format!("{SKILL_URI}{}/{SKILL_FILE}", skill.name().as_str()),
                content: Content::Rendered(Self::document(skill)),
            },
        );
        Ok(files)
    }
}

/// Render one skill as the Markdown an MCP client reads.
///
/// The output is a pure function of `skill`: frontmatter carrying `name` and
/// `description` from the declaration, `generated: true` and a comment that say
/// where the file came from, then the instructions as the body. It reads no
/// file, so the function answers the same bytes for a skill whose directory has
/// been deleted and one whose directory is untouched.
///
/// The instruction body is normalized - `\r\n` becomes `\n` and trailing
/// whitespace is dropped - so the document ends in exactly one newline whatever
/// the declaration's own trailing lines are. That does not make the render
/// depend on anything but its argument; it makes one input with two spellings
/// of the same line ending produce one document.
#[must_use]
pub fn render(skill: &Skill) -> String {
    let name = skill.name().as_str();
    let mut document = String::with_capacity(skill.instructions().len() + 256);
    document.push_str("---\n");
    document.push_str(
        "# Generated by replen from SKILL.toml. It is rendered on request and is never stored.\n",
    );
    document.push_str("name: ");
    document.push_str(&scalar(name));
    document.push('\n');
    document.push_str("description: ");
    document.push_str(&scalar(skill.description()));
    document.push('\n');
    document.push_str("generated: true\n");
    document.push_str("---\n\n# ");
    document.push_str(name);
    document.push_str("\n\n");
    let body = skill.instructions().replace("\r\n", "\n");
    document.push_str(body.trim_end());
    document.push('\n');
    document
}

/// One string as a YAML double-quoted scalar.
///
/// Every value is quoted, because a plain scalar has context-sensitive rules -
/// `key: value: more` is a mapping inside a value, `- x` starts a sequence, a
/// leading `%` is a directive - and the renderer has one value it renders
/// twice per document and no reader to tell it which spelling is safe. The
/// double-quoted style has an escape for every character, so the escaping below
/// is complete rather than best-effort: `\` and `"` are escaped, a newline
/// cannot appear in a frontmatter value at all, every control character becomes
/// `\u00xx`, and the two BMP noncharacters become `\ufffe` / `\uffff` because
/// both YAML readers refuse them raw.
fn scalar(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control.is_control() => {
                // `String`'s `fmt::Write` is infallible, so the `Result` is
                // discarded rather than propagated.
                let _ = write!(out, "\\u{:04x}", u32::from(control));
            }
            // U+FFFE and U+FFFF are category Cn, so `is_control` misses them,
            // but both PyYAML and Ruby Psych refuse a YAML document carrying
            // either raw. A double-quoted scalar may escape them.
            noncharacter @ ('\u{FFFE}' | '\u{FFFF}') => {
                let _ = write!(out, "\\u{:04x}", u32::from(noncharacter));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The skill and file one `skill://` URI names.
///
/// The file half is not checked against [`SKILL_FILE`]: a URI naming
/// `references/guide.md` is a resource read like any other, and the check that
/// the file exists is the lookup in [`Adapter::read`]. A URI under another
/// scheme, or one with an empty half, is not a skill URI at all.
fn split(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix(SKILL_URI)?;
    let (name, file) = rest.split_once('/')?;
    if name.is_empty() || file.is_empty() {
        return None;
    }
    Some((name, file))
}

/// One relative path spelled as URI segments, or `None` when it has no spelling.
///
/// The path is joined with `/` rather than with the platform separator, because
/// a URI is not a path: `references\guide.md` is one file name to a filesystem
/// and one opaque segment to a client, and a resource a client cannot spell is a
/// resource a client cannot ask for.
fn uri_path(relative: &Path) -> Option<String> {
    let mut out = String::new();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let text = part.to_str()?;
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(text);
    }
    if out.is_empty() { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_skills::catalog::Layers;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A fresh directory for one test, removed when the test ends.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// A manifest that validates, with the description and body a test chose.
    ///
    /// The description is encoded as a TOML basic string, so a test passes the
    /// value the declaration is meant to carry: a quote, a backslash or a
    /// control character reaches the parser once, not through a second layer
    /// the test encoded by hand.
    fn manifest(name: &str, description: &str, instructions: &str) -> String {
        let description = toml_string(description);
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{description}\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             {instructions}\n\
             \"\"\"\n"
        )
    }

    /// One string as the body of a TOML basic string.
    ///
    /// TOML's escapes are its own layer, not the renderer's: without this a
    /// description could only be written in a TOML spelling a test got right
    /// by hand, which is the same class of mistake the frontmatter test is
    /// here to catch one layer up.
    fn toml_string(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for character in text.chars() {
            match character {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                control if control.is_control() => {
                    let _ = write!(out, "\\u{:04x}", u32::from(control));
                }
                // TOML permits the BMP noncharacters raw, but the fixture
                // spells them as escapes so the declaration the renderer sees
                // is unambiguous to a reader of the test.
                noncharacter @ ('\u{FFFE}' | '\u{FFFF}') => {
                    let _ = write!(out, "\\u{:04x}", u32::from(noncharacter));
                }
                other => out.push(other),
            }
        }
        out
    }

    /// Write `<root>/<name>/SKILL.toml`.
    fn write_skill(root: &Path, name: &str, body: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory.join(crate::replen_skills::manifest::MANIFEST),
            body,
        )?;
        Ok(())
    }

    /// Write one more file inside a skill directory.
    fn write_file(root: &Path, name: &str, file: &str, text: &str) -> TestResult {
        let path = root.join(name).join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)?;
        Ok(())
    }

    /// The catalog of one fixture root, with no global layer.
    fn load(root: &Path) -> Result<Catalog, Box<dyn std::error::Error>> {
        Ok(Catalog::load(&Layers::new().with_workspace(root))?)
    }

    /// Every file under `root` with its bytes, so "unchanged" is a comparison.
    fn snapshot(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, Box<dyn std::error::Error>> {
        let mut files = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory)? {
                let path = entry?.path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(&path)?);
                }
            }
        }
        Ok(files)
    }

    /// Whether any file in the snapshot is named `SKILL.md`.
    fn names_skill_md(files: &BTreeMap<PathBuf, Vec<u8>>) -> bool {
        files
            .keys()
            .any(|path| path.file_name().is_some_and(|name| name == SKILL_FILE))
    }

    #[test]
    fn sep2640_lists_the_catalog_in_name_order() -> TestResult {
        let dir = temp_dir("sep2640-list");
        let root = dir.join("skills");
        // Written out of name order on purpose: the listing is the catalog's
        // order, not the directory's read order.
        write_skill(
            &root,
            "zeta",
            &manifest("zeta", "Release the build.", "Zeta body."),
        )?;
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "Triage a failing build log.", "Alpha body."),
        )?;
        let catalog = load(&root)?;
        let adapter = Adapter::new(&catalog);

        let listings = adapter.list();
        let names: Vec<&str> = listings.iter().map(Listing::name).collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(listings[0].description(), "Triage a failing build log.");
        assert!(!listings[0].description().contains("body"));
        Ok(())
    }

    /// The whole document, byte for byte, twice.
    ///
    /// The exact string is the assertion because ADR-0004 asks for a render a
    /// client can cache: a change to a byte is a change to the test.
    #[test]
    fn sep2640_get_renders_the_declaration_byte_for_byte() -> TestResult {
        let dir = temp_dir("sep2640-render");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest(
                "triage",
                "Triage a failing build log and name the first actionable error.",
                "Read the log and report the first actionable error.",
            ),
        )?;
        let catalog = load(&root)?;
        let adapter = Adapter::new(&catalog);

        let document = adapter.get("triage")?;
        assert_eq!(document.name(), "triage");
        assert_eq!(
            document.description(),
            "Triage a failing build log and name the first actionable error."
        );
        let expected = concat!(
            "---\n",
            "# Generated by replen from SKILL.toml. It is rendered on request and is never stored.\n",
            "name: \"triage\"\n",
            "description: \"Triage a failing build log and name the first actionable error.\"\n",
            "generated: true\n",
            "---\n",
            "\n",
            "# triage\n",
            "\n",
            "Read the log and report the first actionable error.\n",
        );
        assert_eq!(document.markdown(), expected);

        // A second call is the same bytes: nothing in the render reads a clock,
        // a map or the directory.
        assert_eq!(adapter.get("triage")?.markdown(), expected);
        assert_eq!(
            catalog.show("triage").map(render),
            Some(expected.to_owned())
        );
        Ok(())
    }

    /// One frontmatter value, as [`parse_frontmatter`] reads it.
    #[derive(Debug, PartialEq, Eq)]
    enum Yaml {
        Text(String),
        Bool(bool),
    }

    /// The frontmatter of a rendered document, read as the YAML this crate
    /// emits.
    ///
    /// The crate deliberately has no YAML dependency: the renderer writes one
    /// quoted form, and this function is that form's grammar. It refuses an
    /// unknown escape, an unescaped quote, a raw control character other than
    /// tab, and a raw U+FFFE or U+FFFF - the two BMP noncharacters `PyYAML` and
    /// Ruby Psych also refuse - so an escape arm deleted from `scalar` is a
    /// parse error here and not only a byte the test above happened to
    /// compare.
    fn parse_frontmatter(markdown: &str) -> Result<BTreeMap<String, Yaml>, String> {
        let rest = markdown
            .strip_prefix("---\n")
            .ok_or("the document does not open with frontmatter")?;
        let (frontmatter, _body) = rest
            .split_once("---\n")
            .ok_or("the frontmatter is not closed")?;
        let mut fields = BTreeMap::new();
        for line in frontmatter.lines() {
            let Some((key, value)) = line.split_once(": ") else {
                if line.starts_with('#') {
                    continue;
                }
                return Err(format!("`{line}` is not a comment or a `key: value` line"));
            };
            let value = if let Some(quoted) = value.strip_prefix('"') {
                Yaml::Text(parse_yaml_scalar(quoted)?)
            } else {
                match value {
                    "true" => Yaml::Bool(true),
                    "false" => Yaml::Bool(false),
                    other => return Err(format!("`{other}` is not a quoted scalar or a boolean")),
                }
            };
            if fields.insert(key.to_owned(), value).is_some() {
                return Err(format!("`{key}` is declared twice"));
            }
        }
        Ok(fields)
    }

    /// One double-quoted YAML scalar, with its opening quote already consumed.
    ///
    /// The escape set is the renderer's: `\\`, `\"`, `\n`, `\r`, `\t` and
    /// `\uXXXX`. A general YAML reader also accepts eight other escapes, and
    /// one of those - a backslash before a letter - is exactly the mistake that
    /// turns `C:\q` into invalid YAML, so the narrower set is the stricter
    /// test here rather than a weaker one.
    fn parse_yaml_scalar(quoted: &str) -> Result<String, String> {
        let mut out = String::with_capacity(quoted.len());
        let mut characters = quoted.chars();
        loop {
            let Some(character) = characters.next() else {
                return Err("the quoted scalar is not closed".to_owned());
            };
            match character {
                '"' => {
                    if characters.next().is_some() {
                        return Err(
                            "the quoted scalar has content after its closing quote".to_owned()
                        );
                    }
                    return Ok(out);
                }
                '\\' => {
                    let escape = characters
                        .next()
                        .ok_or("the quoted scalar ends in a backslash")?;
                    match escape {
                        '\\' => out.push('\\'),
                        '"' => out.push('"'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut digits = String::with_capacity(4);
                            for _ in 0..4 {
                                digits.push(
                                    characters
                                        .next()
                                        .ok_or("a `\\u` escape is shorter than four hex digits")?,
                                );
                            }
                            let code = u32::from_str_radix(&digits, 16)
                                .map_err(|_| format!("`\\u{digits}` is not four hex digits"))?;
                            let decoded = char::from_u32(code)
                                .ok_or_else(|| format!("`\\u{digits}` is not a Unicode scalar"))?;
                            out.push(decoded);
                        }
                        other => {
                            return Err(format!(
                                "`\\{other}` is not an escape the renderer writes"
                            ));
                        }
                    }
                }
                control if control.is_control() && control != '\t' => {
                    return Err(format!(
                        "a raw U+{:04X} is not allowed in a quoted YAML scalar",
                        u32::from(control)
                    ));
                }
                noncharacter @ ('\u{FFFE}' | '\u{FFFF}') => {
                    return Err(format!(
                        "a raw U+{:04X} is not allowed in a quoted YAML scalar",
                        u32::from(noncharacter)
                    ));
                }
                other => out.push(other),
            }
        }
    }

    /// Every escape arm the renderer writes is proven by a value it must
    /// escape.
    ///
    /// The first case is the mapping trap a plain scalar falls into: `:` and
    /// `"` inside a value. The others are the arms the review found
    /// unfalsifiable - a backslash that is not the start of an escape, a tab,
    /// a control character and the BMP noncharacters U+FFFE and U+FFFF. Each
    /// case asserts the exact line and then reads the frontmatter back with
    /// the parser above, so a deleted arm fails the line and, where the parser
    /// also refuses the raw character, the parse. The newline and
    /// carriage-return arms are asserted on `scalar` directly below, because
    /// no permitted description can reach them.
    #[test]
    fn sep2640_a_description_yaml_would_misread_is_quoted_and_escaped() -> TestResult {
        let cases: [(&str, &str, &str); 6] = [
            (
                "triage",
                r#"Build logs: the "first" error, not: all of them."#,
                r#"description: "Build logs: the \"first\" error, not: all of them.""#,
            ),
            (
                "backslash",
                r"Handle C:\q.",
                r#"description: "Handle C:\\q.""#,
            ),
            ("tab", "Handle\tthis.", r#"description: "Handle\tthis.""#),
            (
                "control",
                "Bell\u{7} here.",
                r#"description: "Bell\u0007 here.""#,
            ),
            (
                "noncharacter-fffe",
                "First \u{FFFE}.",
                r#"description: "First \ufffe.""#,
            ),
            (
                "noncharacter-ffff",
                "Second \u{FFFF}.",
                r#"description: "Second \uffff.""#,
            ),
        ];
        let dir = temp_dir("sep2640-frontmatter");
        let root = dir.join("skills");
        for &(name, description, _) in &cases {
            write_skill(&root, name, &manifest(name, description, "Body."))?;
        }
        let catalog = load(&root)?;
        assert_eq!(
            catalog.list().len(),
            cases.len(),
            "a fixture description was refused, so its skill never reached the catalog"
        );
        let adapter = Adapter::new(&catalog);

        for &(name, description, expected_line) in &cases {
            let markdown = adapter.get(name)?.markdown().to_owned();
            let Some(rest) = markdown.strip_prefix("---\n") else {
                return Err("the document does not open with frontmatter".into());
            };
            let Some((frontmatter, _body)) = rest.split_once("---\n") else {
                return Err("the frontmatter is not closed".into());
            };
            let lines: Vec<&str> = frontmatter.lines().collect();
            assert_eq!(
                lines[0],
                "# Generated by replen from SKILL.toml. It is rendered on request and is never stored."
            );
            assert_eq!(lines[1], format!("name: \"{name}\""));
            assert_eq!(lines[2], expected_line);
            assert_eq!(lines[3], "generated: true");
            assert_eq!(lines.len(), 4, "an unescaped newline split the frontmatter");

            let parsed = parse_frontmatter(&markdown)?;
            assert_eq!(parsed.get("name"), Some(&Yaml::Text(name.to_owned())));
            assert_eq!(
                parsed.get("description"),
                Some(&Yaml::Text(description.to_owned()))
            );
            assert_eq!(parsed.get("generated"), Some(&Yaml::Bool(true)));
            assert_eq!(parsed.len(), 3, "the frontmatter has an unexpected key");
        }
        Ok(())
    }

    /// The two arms no permitted description can reach are still proven.
    ///
    /// `check_one_line` refuses a description containing a newline or a
    /// carriage return, so the frontmatter test can never exercise those arms.
    /// `scalar` is the function that owns them, so it is asserted directly:
    /// deleting either arm leaves an escaping that is wrong even though no
    /// declaration can currently produce one.
    #[test]
    fn sep2640_scalar_escapes_newline_and_carriage_return() {
        assert_eq!(scalar("\n"), "\"\\n\"");
        assert_eq!(scalar("\r"), "\"\\r\"");
    }

    /// A full client cycle leaves the skill directory exactly as it was.
    ///
    /// This is the item's evidence sentence, at the seam this crate owns: the
    /// client lists, reads, lists a directory and reads every URI, and the tree
    /// (every path and every byte) is compared before and after. A `SKILL.md` is
    /// neither present before nor created after.
    #[test]
    fn sep2640_reading_a_skill_leaves_its_directory_byte_for_byte_unchanged() -> TestResult {
        let dir = temp_dir("sep2640-no-write");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest("triage", "Triage a failing build log.", "Read the log."),
        )?;
        write_file(&root, "triage", "references/guide.md", "REFERENCE BODY.")?;
        write_file(&root, "triage", "assets/template.txt", "ASSET BODY.")?;
        let catalog = load(&root)?;
        let adapter =
            Adapter::with_capabilities(&catalog, Capabilities::default().with_directory_read());

        let before = snapshot(&root)?;
        assert!(
            !names_skill_md(&before),
            "the fixture already had a SKILL.md: {before:?}"
        );

        assert_eq!(adapter.list().len(), 1);
        let document = adapter.get("triage")?;
        assert!(document.markdown().contains("Read the log."));
        let files = adapter.directory("triage")?;
        assert_eq!(files.len(), 3);
        for file in &files {
            adapter.read(file.uri())?;
        }

        let after = snapshot(&root)?;
        assert_eq!(before, after, "serving a skill wrote to its directory");
        assert!(
            !names_skill_md(&after),
            "serving a skill materialized a SKILL.md: {after:?}"
        );
        Ok(())
    }

    #[test]
    fn sep2640_an_unknown_skill_is_a_typed_refusal() -> TestResult {
        let dir = temp_dir("sep2640-unknown");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest("triage", "Triage a failing build log.", "Read the log."),
        )?;
        let catalog = load(&root)?;
        let adapter = Adapter::new(&catalog);

        match adapter.get("missing") {
            Err(SepError::Unknown { name }) => assert_eq!(name, "missing"),
            other => return Err(format!("expected `Unknown`, got {other:?}").into()),
        }
        match adapter.read("skill://missing/SKILL.md") {
            Err(SepError::Unknown { name }) => assert_eq!(name, "missing"),
            other => return Err(format!("expected `Unknown`, got {other:?}").into()),
        }
        Ok(())
    }

    /// The capability flag gates the method and the advertisement together.
    ///
    /// Both halves are asserted in both directions: with the flag off the method
    /// refuses and no name is advertised, and with it on the method answers and
    /// the name is the one advertised. A flag advertised without a method, or a
    /// method answered by an unadvertised flag, fails here.
    #[test]
    fn sep2640_the_directory_capability_gates_the_listing() -> TestResult {
        let dir = temp_dir("sep2640-capability");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest("triage", "Triage a failing build log.", "Read the log."),
        )?;
        write_file(&root, "triage", "references/guide.md", "REFERENCE BODY.")?;
        let catalog = load(&root)?;

        let off = Adapter::new(&catalog);
        assert_eq!(off.capabilities().advertised(), Vec::<&str>::new());
        match off.directory("triage") {
            Err(SepError::NotAdvertised { capability }) => {
                assert_eq!(capability, Capabilities::DIRECTORY_READ);
            }
            other => return Err(format!("expected `NotAdvertised`, got {other:?}").into()),
        }
        // The core read is not gated: a client that knows the URI may read it.
        assert!(off.read("skill://triage/SKILL.md")?.is_rendered());
        assert!(
            !off.read("skill://triage/references/guide.md")?
                .is_rendered()
        );

        let on =
            Adapter::with_capabilities(&catalog, Capabilities::default().with_directory_read());
        assert_eq!(on.capabilities().advertised(), ["resources/directory/read"]);
        assert!(on.capabilities().directory_read());
        let files = on.directory("triage")?;
        let uris: Vec<&str> = files.iter().map(SkillFile::uri).collect();
        assert_eq!(
            uris,
            [
                "skill://triage/SKILL.md",
                "skill://triage/references/guide.md"
            ]
        );
        Ok(())
    }

    /// A skill URI reads the rendered document or the vetted path, and says which.
    #[test]
    fn sep2640_a_uri_reads_a_rendered_document_or_a_stored_file() -> TestResult {
        let dir = temp_dir("sep2640-read");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest("triage", "Triage a failing build log.", "Read the log."),
        )?;
        write_file(&root, "triage", "references/guide.md", "REFERENCE BODY.")?;
        let catalog = load(&root)?;
        let adapter = Adapter::new(&catalog);

        let rendered = adapter.read("skill://triage/SKILL.md")?;
        let document = rendered.document().ok_or("the URI did not render")?;
        assert_eq!(document.markdown(), adapter.get("triage")?.markdown());
        assert!(rendered.resource().is_none());

        let stored = adapter.read("skill://triage/references/guide.md")?;
        assert!(!stored.is_rendered());
        let resource = stored.resource().ok_or("the URI did not resolve")?;
        assert_eq!(resource.relative(), Path::new("references/guide.md"));
        assert!(resource.path().is_file());
        assert!(stored.document().is_none());

        match adapter.read("skill://triage/references/missing.md") {
            Err(SepError::UnknownResource { uri }) => {
                assert_eq!(uri, "skill://triage/references/missing.md");
            }
            other => return Err(format!("expected `UnknownResource`, got {other:?}").into()),
        }
        for malformed in [
            "vault://notes/x.md",
            "skill://triage",
            "skill:///SKILL.md",
            "skill://triage/",
        ] {
            match adapter.read(malformed) {
                Err(SepError::Malformed { uri }) => assert_eq!(uri, malformed),
                other => {
                    return Err(
                        format!("expected `Malformed` for `{malformed}`, got {other:?}").into(),
                    );
                }
            }
        }
        Ok(())
    }

    /// A resource that escapes its directory is a listing refusal, not a URI.
    #[cfg(unix)]
    #[test]
    fn sep2640_a_resource_symlink_may_not_be_addressed() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("sep2640-escape");
        let root = dir.join("skills");
        write_skill(
            &root,
            "triage",
            &manifest("triage", "Triage a failing build log.", "Read the log."),
        )?;
        write_file(&root, "triage", "references/keep.md", "kept")?;
        std::fs::write(dir.join("outside.txt"), "outside")?;
        symlink(
            dir.join("outside.txt"),
            root.join("triage/references/link.md"),
        )?;
        let catalog = load(&root)?;
        let adapter =
            Adapter::with_capabilities(&catalog, Capabilities::default().with_directory_read());

        match adapter.directory("triage") {
            Err(SepError::Resources(ResourceError::Escape { path })) => {
                assert!(path.ends_with("references/link.md"), "{}", path.display());
            }
            other => return Err(format!("expected an escape refusal, got {other:?}").into()),
        }

        // The rendered document is a function of the declaration, so a resource
        // directory that cannot be walked does not take `SKILL.md` with it; a
        // stored-file read does walk it, and refuses rather than guessing which
        // file the client meant.
        assert!(
            adapter
                .read("skill://triage/SKILL.md")?
                .document()
                .is_some()
        );
        match adapter.read("skill://triage/references/keep.md") {
            Err(SepError::Resources(ResourceError::Escape { .. })) => {}
            other => return Err(format!("expected an escape refusal, got {other:?}").into()),
        }
        Ok(())
    }
}
