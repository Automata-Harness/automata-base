//! Reading `tools.toml` under the marker, the file that binds a capability to a backend.
//!
//! This is customization layer 1 (ADR-0003): switching a backend is a config
//! change, never a rebuild. The file holds one entry per capability, the
//! backend name in force, and this module turns it into [`Backends`].
//!
//! # Why this is read here and not through `replen-config`
//!
//! `replen-config` owns the layers, the provenance and `explain`, and the obvious
//! design is for this crate to hand it the file. It cannot, for two reasons,
//! and both are worth writing down because the workaround is visible.
//!
//! 1. **The shapes fight.** `replen-config` validates a document against the paths
//!    its schema declares, which are derived from its built-in defaults.
//!    `[tools.backends]` is one of its two open maps, and its own defaults
//!    comment says a value there is `"shell"`, `"native"` or a crate name - but
//!    the value type is an enum of the first two, so `search = "ripgrep"` is
//!    refused as an invalid value although the key is known. A per-capability
//!    table, `[tools.search] backend = "ripgrep"`, is refused instead as an
//!    unknown key. There is no shape that both names a backend and parses.
//! 2. **The dependency is not there.** The crate census gives `replen-tools`
//!    `serde` and `serde_json`; a new external dependency is a plan amendment
//!    with `Cargo.toml` and `Cargo.lock` claimed exclusively, and this item
//!    claims neither.
//!
//! So the file is read here, and the shape chosen is the one whose *key* the
//! schema already knows: `[tools.backends]`, the open map. Only the value type
//! is too narrow, so widening `crate::replen_config::Backend` to admit a backend name is
//! a one-type change that needs no edit to the file - where inventing
//! `[tools.<capability>]` tables would leave a key the schema must learn
//! forever. The `version` key is likewise `replen-config`'s own root key, in the
//! same `major.minor` string form, and is checked against `crate::replen_core::SCHEMA`.
//!
//! The consequence is worth stating rather than discovering: `replen config check`
//! reports the workspace's `tools.toml` under the marker as invalid today, because it walks
//! the same file and refuses the value type. That is a defect in the value
//! type, not in this file, and it is recorded in the file's own header so the
//! next reader meets the explanation before the error.
//!
//! # The subset that is accepted
//!
//! The reader accepts exactly what the file uses and refuses the rest with a
//! code and a line number, in the spirit of "an unknown key is an error":
//!
//! - blank lines and `#` comments;
//! - `version = "1.0"` before any table, required;
//! - one `[tools.backends]` header;
//! - `<capability> = "<backend name>"` lines inside it, where the name is
//!   letters, digits, `-` and `_`.
//!
//! It is a stopgap and it is honest about it: the day `replen-tools` may take
//! `toml` as a dependency, this module keeps its public shape and its body
//! becomes `toml::Table`. What it must never do is grow into a TOML parser with
//! opinions of its own.

use std::collections::BTreeMap;
use std::path::Path;

use crate::replen_core::{SCHEMA, Version, WORKSPACE_MARKER};

use crate::replen_tools::capability::Capability;
use crate::replen_tools::error::ToolError;

/// The file the registry reads, relative to a workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn file() -> String {
    format!("{WORKSPACE_MARKER}/tools.toml")
}

/// The only table the file may contain.
const SECTION: &str = "tools.backends";

/// The backend each capability was configured with.
///
/// A capability the file does not name keeps its compiled-in default, which is
/// why this is a sparse map rather than one entry per capability: a workspace
/// overrides what it cares about and inherits the rest, exactly as a config
/// layer should.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Backends {
    entries: BTreeMap<Capability, String>,
}

impl Backends {
    /// Nothing configured: every capability falls back to its default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The backend configured for one capability, if the file named one.
    #[must_use]
    pub fn get(&self, capability: Capability) -> Option<&str> {
        self.entries.get(&capability).map(String::as_str)
    }

    /// How many capabilities the file names.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the file names no capability at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Read a workspace's `tools.toml` under the marker.
    ///
    /// A workspace with no such file is not an error: the compiled-in defaults
    /// are the lowest layer, so an absent file means "all defaults". A file that
    /// exists and cannot be read is an error, because silently treating an
    /// unreadable file as absent is the silent default this crate exists to
    /// refuse.
    ///
    /// # Errors
    ///
    /// [`ToolError::Config`] when the file exists but cannot be read, and when
    /// it does not parse: see [`Backends::parse`] for the document it accepts.
    pub fn load(root: &Path) -> Result<Self, ToolError> {
        let path = root.join(file());
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(error) => Err(ToolError::Config {
                line: None,
                message: format!("cannot read {}: {error}", path.display()),
            }),
        }
    }

    /// Parse the text of `tools.toml` under the marker.
    ///
    /// The names are not checked against the catalogue here. A name this build
    /// does not know is a *resolution* refusal carrying the key, the name, the
    /// alternatives and the fallback, and parsing it into that refusal's shape
    /// would lose the alternatives; the reader's job is the document, and the
    /// registry's is the catalogue.
    ///
    /// # Errors
    ///
    /// [`ToolError::Config`] for a document that does not fit the accepted
    /// subset: a line that is neither a table header nor `key = value`; a
    /// header other than `[tools.backends]`, or that header twice; a key
    /// before the section other than `version`; `version` set twice or after
    /// the header, unquoted, not `major.minor`, or not the schema in force; a
    /// capability the file does not know or sets twice; a value that is not a
    /// quoted backend name; or no `version` at all. The refusal carries the
    /// 1-based line whenever there is one.
    pub fn parse(text: &str) -> Result<Self, ToolError> {
        let mut entries: BTreeMap<Capability, String> = BTreeMap::new();
        let mut version: Option<Version> = None;
        let mut in_section = false;

        for (index, raw) in text.lines().enumerate() {
            let number = index + 1;
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }

            if let Some(header) = line
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                let header = header.trim();
                if header != SECTION {
                    return Err(bad(
                        number,
                        format!(
                            "`[{header}]` is not a table this file may contain; the only one is `[{SECTION}]`"
                        ),
                    ));
                }
                if in_section {
                    return Err(bad(number, format!("`[{SECTION}]` appears twice")));
                }
                in_section = true;
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                return Err(bad(
                    number,
                    format!("`{line}` is neither a table header nor `key = value`"),
                ));
            };
            let key = key.trim();
            let value = value.trim();

            if !in_section {
                if key != "version" {
                    return Err(bad(
                        number,
                        format!(
                            "`{key}` is not a key this file may set before `[{SECTION}]`; only `version` may appear there"
                        ),
                    ));
                }
                if version.is_some() {
                    return Err(bad(number, "`version` is set twice".to_owned()));
                }
                version = Some(version_of(value, number)?);
                continue;
            }

            if key == "version" {
                return Err(bad(
                    number,
                    "`version` must come before any table header".to_owned(),
                ));
            }
            let capability = Capability::parse(key).ok_or_else(|| {
                bad(
                    number,
                    format!("`{key}` is not a capability; known: {}", capability_list()),
                )
            })?;
            let name = quoted(value).ok_or_else(|| {
                bad(
                    number,
                    format!(
                        "the backend for `{key}` must be a quoted name, for example \"ripgrep\""
                    ),
                )
            })?;
            if !is_backend_name(name) {
                return Err(bad(
                    number,
                    format!("`{name}` is not a backend name: letters, digits, `-` and `_` only"),
                ));
            }
            if entries.insert(capability, name.to_owned()).is_some() {
                return Err(bad(number, format!("`{key}` is set twice")));
            }
        }

        if version.is_none() {
            return Err(ToolError::Config {
                line: None,
                message: format!(
                    "the file declares no `version`; the schema version in force is `{SCHEMA}`"
                ),
            });
        }

        Ok(Self { entries })
    }
}

/// Build a refusal that knows its line.
const fn bad(line: usize, message: String) -> ToolError {
    ToolError::Config {
        line: Some(line),
        message,
    }
}

/// Parse a `version` value and check it against the schema in force.
fn version_of(value: &str, number: usize) -> Result<Version, ToolError> {
    let text = quoted(value).ok_or_else(|| {
        bad(
            number,
            "`version` must be a quoted `major.minor` string, for example \"1.0\"".to_owned(),
        )
    })?;
    let parsed = Version::parse(text).map_err(|error| bad(number, error.to_string()))?;
    parsed
        .check(SCHEMA)
        .map_err(|error| bad(number, error.to_string()))?;
    Ok(parsed)
}

/// The capability names, comma-separated, for a refusal that lists them.
fn capability_list() -> String {
    Capability::ALL
        .iter()
        .map(|capability| capability.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Remove a trailing comment, leaving a `#` inside a quoted value alone.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, character) in line.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// The inside of a double-quoted value, when the value is exactly that.
///
/// A literal string, an escape sequence or a bare word is refused rather than
/// interpreted: this reader has no business having a second opinion about what
/// a value means, and a backend name never needs one.
fn quoted(value: &str) -> Option<&str> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    if inner.contains('"') || inner.contains('\\') {
        return None;
    }
    Some(inner)
}

/// Whether a value is shaped like a backend name.
fn is_backend_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_bridge::ErrorCode;
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_full_file_names_every_capability() -> TestResult {
        let text = "version = \"1.0\"\n\n[tools.backends]\nsearch = \"ugrep\"\ndiff = \"similar\"\n\
                    ast = \"ast-grep\"\nmarkdown = \"comrak\"\ngraph-layout = \"none\"\n";
        let backends = Backends::parse(text)?;
        assert_eq!(backends.len(), 5);
        assert_eq!(backends.get(Capability::Search), Some("ugrep"));
        assert_eq!(backends.get(Capability::GraphLayout), Some("none"));
        Ok(())
    }

    #[test]
    fn comments_and_blank_lines_are_not_entries() -> TestResult {
        let text = "# what this file is\n\nversion = \"1.0\" # the schema in force\n\n\
                    [tools.backends] # by capability\n# search = \"ugrep\"\ndiff = \"similar\"\n";
        let backends = Backends::parse(text)?;
        assert_eq!(backends.len(), 1);
        assert_eq!(backends.get(Capability::Diff), Some("similar"));
        assert_eq!(backends.get(Capability::Search), None);
        Ok(())
    }

    #[test]
    fn a_file_with_no_version_is_refused() {
        let Err(error) = Backends::parse("[tools.backends]\nsearch = \"ripgrep\"\n") else {
            panic!("a file without a version must be refused");
        };
        assert_eq!(error.code(), ErrorCode::SchemaInvalid);
        assert_eq!(error.line(), None);
        assert!(error.to_string().contains("version"), "{error}");
    }

    #[test]
    fn a_newer_schema_version_is_refused_with_its_line() {
        let Err(error) = Backends::parse("version = \"2.0\"\n[tools.backends]\n") else {
            panic!("a newer major must be refused");
        };
        assert_eq!(error.code(), ErrorCode::SchemaInvalid);
        assert_eq!(error.line(), Some(1));
        assert!(error.to_string().contains("2.0"), "{error}");
    }

    #[test]
    fn an_unknown_capability_is_refused_and_lists_the_known_ones() {
        let text = "version = \"1.0\"\n[tools.backends]\nserch = \"ripgrep\"\n";
        let Err(error) = Backends::parse(text) else {
            panic!("an unknown capability must be refused");
        };
        assert_eq!(error.line(), Some(3));
        let rendered = error.to_string();
        assert!(rendered.contains("serch"), "{rendered}");
        assert!(rendered.contains("graph-layout"), "{rendered}");
    }

    #[test]
    fn an_unknown_table_is_refused_by_name() {
        let text = "version = \"1.0\"\n[tools.search]\nbackend = \"ripgrep\"\n";
        let Err(error) = Backends::parse(text) else {
            panic!("an unknown table must be refused");
        };
        assert_eq!(error.line(), Some(2));
        assert!(error.to_string().contains("[tools.search]"), "{error}");
    }

    #[test]
    fn a_bare_word_value_is_refused() {
        let text = "version = \"1.0\"\n[tools.backends]\nsearch = ripgrep\n";
        let Err(error) = Backends::parse(text) else {
            panic!("an unquoted name must be refused");
        };
        assert_eq!(error.line(), Some(3));
        assert!(error.to_string().contains("quoted"), "{error}");
    }

    #[test]
    fn a_value_that_is_not_a_name_is_refused() {
        let text = "version = \"1.0\"\n[tools.backends]\nsearch = \"rip grep\"\n";
        let Err(error) = Backends::parse(text) else {
            panic!("a name with a space must be refused");
        };
        assert_eq!(error.line(), Some(3));
        assert!(error.to_string().contains("backend name"), "{error}");
    }

    #[test]
    fn a_capability_set_twice_is_refused_rather_than_resolved_by_order() {
        let text =
            "version = \"1.0\"\n[tools.backends]\nsearch = \"ripgrep\"\nsearch = \"ugrep\"\n";
        let Err(error) = Backends::parse(text) else {
            panic!("a duplicate entry must be refused");
        };
        assert_eq!(error.line(), Some(4));
    }

    #[test]
    fn version_after_a_table_header_is_refused_with_a_hint() {
        let text = "[tools.backends]\nversion = \"1.0\"\n";
        let Err(error) = Backends::parse(text) else {
            panic!("a misplaced version must be refused");
        };
        assert!(error.to_string().contains("before any table"), "{error}");
    }

    #[test]
    fn an_unknown_backend_name_parses_because_the_registry_owns_that_refusal() -> TestResult {
        let backends =
            Backends::parse("version = \"1.0\"\n[tools.backends]\nsearch = \"katana\"\n")?;
        assert_eq!(backends.get(Capability::Search), Some("katana"));
        Ok(())
    }

    #[test]
    fn a_missing_file_is_all_defaults() -> TestResult {
        let root = TempDir::new("tools-absent")?;
        let backends = Backends::load(&root)?;
        assert!(backends.is_empty());
        Ok(())
    }

    #[test]
    fn a_file_is_read_from_the_workspace_root() -> TestResult {
        let root = TempDir::new("tools-load")?;
        let directory = root.join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory.join("tools.toml"),
            "version = \"1.0\"\n[tools.backends]\nmarkdown = \"comrak\"\n",
        )?;
        let backends = Backends::load(&root)?;
        assert_eq!(backends.get(Capability::Markdown), Some("comrak"));
        Ok(())
    }

    /// The shipped tools backend table, extracted from canonical config.toml.
    fn shipped() -> String {
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-tools"))
            .join("..")
            .join("..")
            .join(WORKSPACE_MARKER)
            .join("config.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => panic!("{} must be readable: {error}", path.display()),
        };
        let mut section = String::from("version = \"1.0\"\n[tools.backends]\n");
        let mut inside = false;
        for line in text.lines() {
            if line.trim() == "[tools.backends]" {
                inside = true;
                continue;
            }
            if inside && line.trim_start().starts_with('[') {
                break;
            }
            if inside {
                section.push_str(line);
                section.push('\n');
            }
        }
        section
    }

    #[test]
    fn the_shipped_file_parses_and_names_the_compiled_in_defaults() -> TestResult {
        let backends = Backends::parse(&shipped())?;
        assert_eq!(
            backends.len(),
            Capability::ALL.len(),
            "the shipped file must name every capability, so a reader can see what each one selects"
        );
        for capability in Capability::ALL {
            assert_eq!(
                backends.get(capability),
                Some(capability.default_backend()),
                "the shipped file disagrees with the compiled-in default for {capability}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_shipped_file_is_ascii() {
        assert!(shipped().is_ascii(), "the shipped file must be ASCII");
    }
}
