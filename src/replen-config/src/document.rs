//! Reading one configuration document.
//!
//! A document is TOML text. It is read in three passes, and the order matters
//! because each pass answers a question the next one needs:
//!
//! 1. Parse to a table. A syntax error is a [`ConfigError::Syntax`] carrying
//!    the line and column the parser reported.
//! 2. Walk the table against the paths the schema knows, which are derived by
//!    flattening the built-in defaults. A path the schema does not know is a
//!    [`ConfigError::UnknownKey`] naming the file, the line and the dotted key.
//! 3. Deserialize into [`Config`]. Anything left is a wrong type or a value
//!    outside an enumeration, which is a [`ConfigError::Invalid`].
//!
//! The known-path set is derived from the defaults rather than written down, so
//! a field added to the schema is known the moment it has a default value, and
//! a field removed cannot linger as a phantom key.

use std::collections::BTreeSet;

use toml::Table;
use toml::Value;

use crate::replen_config::error::{ConfigError, Line, Origin};
use crate::replen_config::schema::Config;

/// Dotted paths whose children are named by the user rather than the schema:
/// the tool-backend map, the provider catalogue, the routing roles and the
/// routing model catalogue.
///
/// These are the open maps in the schema. Everything else is closed, which is
/// what makes an unknown key detectable at all. The four split two ways by what
/// their values are, and neither way loses the typo check:
///
/// - `providers.catalog` and `routing.models` hold a typed struct with
///   `deny_unknown_fields`, so a typo *inside* an entry is caught by the
///   deserialize pass rather than by the known-path walk. `providers.catalog`
///   has worked this way since F0.4.
/// - `tools.backends` and `routing.roles` hold a scalar or a list of names. A
///   child there is data - a tool name, a role name - and a name nobody uses is
///   a name nobody uses, not a malformed key.
pub(crate) const OPEN_MAPS: [&str; 7] = [
    "tools.backends",
    "providers.catalog",
    "routing.roles",
    "routing.models",
    "extensions.tools",
    "extensions.plugins",
    "mcp.servers",
];

/// The open map a key sits under, when it sits under one.
///
/// A child of an open map is user data the schema does not name, so its shape
/// is validated by the entry type rather than by the known-path walk. This is
/// what lets the writer accept `providers.catalog.<name>.kind` without the
/// schema enumerating every provider.
#[must_use]
pub fn open_map_prefix(key: &str) -> Option<&'static str> {
    OPEN_MAPS.iter().copied().find(|open| {
        key.strip_prefix(open)
            .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1)
    })
}

/// The schema paths the built-in defaults describe.
///
/// Built from the defaults' own text, so it cannot drift from the structs.
#[must_use]
pub fn known_paths(defaults: &Table) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    flatten(&Value::Table(defaults.clone()), "", &mut paths);
    paths
}

/// Collect every leaf path of a table, stopping at an open map.
fn flatten(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Table(table) => {
            if OPEN_MAPS.contains(&prefix) {
                // The path itself is known; its children are user data.
                out.insert(prefix.to_owned());
                return;
            }
            for (key, child) in table {
                let path = join(prefix, key);
                flatten(child, &path, out);
            }
            if table.is_empty() {
                // An empty table is a leaf: the defaults set it to nothing, and
                // a layer may replace it wholesale.
                out.insert(prefix.to_owned());
            }
        }
        _ => {
            out.insert(prefix.to_owned());
        }
    }
}

/// Join a dotted path.
fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

/// Whether a path is covered by the schema.
///
/// Covered means: it is a known leaf, it is a prefix of one (so a whole table
/// may be addressed), or it sits under an open map.
fn is_known(path: &str, known: &BTreeSet<String>) -> bool {
    if known.contains(path) {
        return true;
    }
    let below = format!("{path}.");
    if known
        .range(below.clone()..)
        .next()
        .is_some_and(|next| next.starts_with(&below))
    {
        return true;
    }
    OPEN_MAPS.iter().any(|open| {
        path.strip_prefix(open)
            .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1)
    })
}

/// Walk a table and return the first path the schema does not know.
fn first_unknown(value: &Value, prefix: &str, known: &BTreeSet<String>) -> Option<String> {
    let Value::Table(table) = value else {
        return None;
    };
    if OPEN_MAPS.contains(&prefix) {
        return None;
    }
    for (key, child) in table {
        let path = join(prefix, key);
        if !is_known(&path, known) {
            return Some(path);
        }
        if let Some(deeper) = first_unknown(child, &path, known) {
            return Some(deeper);
        }
    }
    None
}

/// Find the 1-based line a dotted key is written on.
///
/// The parser's spans are not reachable through `serde`, so this scans the
/// document: it tracks the current table header and compares the fully
/// qualified key of each assignment. An assignment whose value is an inline
/// table is scanned too, so `git = { history = "merge", bogus = 1 }` names the
/// line it is written on. A key the scanner cannot find is named without a
/// line rather than with a wrong one.
pub(crate) fn locate_key(text: &str, path: &str) -> Option<usize> {
    let mut header: Vec<String> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim().to_owned();
        if line.is_empty() {
            continue;
        }
        if let Some(inner) = line
            .strip_prefix("[[")
            .and_then(|rest| rest.strip_suffix("]]"))
            .or_else(|| {
                line.strip_prefix('[')
                    .and_then(|rest| rest.strip_suffix(']'))
            })
        {
            header = dotted_parts(inner);
            if header.join(".") == path {
                return Some(index + 1);
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut qualified = header.clone();
        qualified.extend(dotted_parts(key));
        let qualified = qualified.join(".");
        if qualified == path {
            return Some(index + 1);
        }
        if let Some(rest) = path.strip_prefix(&format!("{qualified}.")) {
            let parts: Vec<&str> = rest.split('.').collect();
            if inline_table_contains(value, &parts) {
                return Some(index + 1);
            }
        }
    }
    None
}

/// Split a dotted key into its parts, leaving a quoted `.` alone.
fn dotted_parts(text: &str) -> Vec<String> {
    split_top_level(text, '.')
        .into_iter()
        .map(|part| part.trim().trim_matches('"').trim_matches('\'').to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Whether an inline-table value contains a dotted path.
fn inline_table_contains(value: &str, parts: &[&str]) -> bool {
    if parts.is_empty() {
        return false;
    }
    let value = value.trim();
    let Some(inner) = value
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    for entry in split_top_level(inner, ',') {
        let Some((key, item)) = split_top_level_once(entry, '=') else {
            continue;
        };
        let key = dotted_parts(key);
        if key.is_empty() || key.len() > parts.len() {
            continue;
        }
        if !key.iter().zip(parts).all(|(key, part)| key == part) {
            continue;
        }
        if key.len() == parts.len() {
            return true;
        }
        if inline_table_contains(item, &parts[key.len()..]) {
            return true;
        }
    }
    false
}

/// Split `text` on `separator` at bracket depth zero, outside quotes.
fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
            }
            '{' | '[' if quote.is_none() => depth += 1,
            '}' | ']' if quote.is_none() => depth = depth.saturating_sub(1),
            _ if character == separator && quote.is_none() && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Split `text` at the first `separator` at bracket depth zero, outside quotes.
fn split_top_level_once(text: &str, separator: char) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
            }
            '{' | '[' if quote.is_none() => depth += 1,
            '}' | ']' if quote.is_none() => depth = depth.saturating_sub(1),
            _ if character == separator && quote.is_none() && depth == 0 => {
                return Some((&text[..index], &text[index + character.len_utf8()..]));
            }
            _ => {}
        }
    }
    None
}

/// Remove a trailing comment, leaving `#` inside a quoted string alone.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
            }
            '#' if quote.is_none() => return &line[..index],
            _ => {}
        }
    }
    line
}

/// A parsed layer document: its table and where it came from.
#[derive(Debug, Clone)]
pub struct Document {
    /// The layer the document belongs to.
    pub origin: Origin,
    /// The table it parsed to.
    pub table: Table,
}

impl Document {
    /// Parse and validate one document against the schema's known paths.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Syntax`] when the text is not TOML,
    /// [`ConfigError::UnknownKey`] when the document carries a key the schema
    /// does not know, and [`ConfigError::Invalid`] when a value does not fit
    /// the schema: a wrong type, an enumeration value outside its set, or an
    /// unknown field inside a typed open-map entry.
    pub fn parse(
        origin: Origin,
        text: &str,
        known: &BTreeSet<String>,
    ) -> Result<Self, ConfigError> {
        let table: Table = text.parse::<Table>().map_err(|error| {
            let (line, column) = error
                .span()
                .map_or((1, 1), |span| line_column(text, span.start));
            ConfigError::Syntax {
                origin: origin.clone(),
                line,
                column,
                message: error.message().to_owned(),
            }
        })?;

        let value = Value::Table(table.clone());
        if let Some(key) = first_unknown(&value, "", known) {
            return Err(ConfigError::UnknownKey {
                origin,
                line: locate_key(text, &key).map_or_else(Line::unknown, Line::at),
                key,
            });
        }

        // The unknown-key walk above has already run, so a failure here is a
        // type mismatch or a bad enumeration value. Deserializing also proves
        // the table fits the schema, which is what makes the merge sound.
        let value = Value::Table(table.clone());
        value.try_into::<Config>().map_err(|error| {
            let (line, message) = describe(&error, text);
            ConfigError::Invalid {
                origin: origin.clone(),
                line,
                message,
            }
        })?;

        Ok(Self { origin, table })
    }

    /// Validate an already-parsed table.
    ///
    /// Used for session flags, which are built as a table rather than parsed
    /// from text, so there is no line to point at.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownKey`] when the table carries a key the schema does
    /// not know, and [`ConfigError::Invalid`] when a value does not fit the
    /// schema: a wrong type, an enumeration value outside its set, or an
    /// unknown field inside a typed open-map entry.
    pub fn from_table(
        origin: Origin,
        table: Table,
        known: &BTreeSet<String>,
    ) -> Result<Self, ConfigError> {
        let value = Value::Table(table.clone());
        if let Some(key) = first_unknown(&value, "", known) {
            return Err(ConfigError::UnknownKey {
                origin,
                line: Line::unknown(),
                key,
            });
        }
        value.try_into::<Config>().map_err(|error| {
            let (_, message) = describe(&error, "");
            ConfigError::Invalid {
                origin: origin.clone(),
                line: Line::unknown(),
                message,
            }
        })?;
        Ok(Self { origin, table })
    }
}

/// Turn a deserialization error into a line and a message.
///
/// A spanned error can be located in the document, so its message is the
/// parser's own. An unspanned one cannot, and `toml`'s `Display` then appends
/// the failing key path after `in`, which is the part worth keeping: it is the
/// only place the failing key is named.
fn describe(error: &toml::de::Error, text: &str) -> (Line, String) {
    if let Some(span) = error.span()
        && !text.is_empty()
    {
        return (
            Line::at(line_column(text, span.start).0),
            error.message().to_owned(),
        );
    }

    // No span: the failing value's key path is all `toml` gives back, and it is
    // rendered as a trailing `in <path>` line. Recover it, locate the key in
    // the document ourselves, and fold the path into the message so the result
    // stays one line.
    let rendered = error.to_string();
    let rendered = rendered.trim_end();
    let (message, path) = rendered.rsplit_once('\n').map_or_else(
        || (rendered.to_owned(), None),
        |(head, tail)| {
            tail.strip_prefix("in `")
                .and_then(|rest| rest.strip_suffix('`'))
                .map_or_else(
                    || (rendered.to_owned(), None),
                    |path| (format!("{head} (in `{path}`)"), Some(path.to_owned())),
                )
        },
    );
    let line = path
        .as_deref()
        .and_then(|path| locate_key(text, path))
        .map_or_else(Line::unknown, Line::at);
    (line, message)
}

/// Translate a byte offset into a 1-based line and column.
pub(crate) fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = before.rfind('\n').map_or_else(
        || before.chars().count() + 1,
        |newline| before[newline + 1..].chars().count() + 1,
    );
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_config::defaults_table;
    use crate::replen_core::WORKSPACE_MARKER;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The file name a refusal is asserted to name, built from the marker.
    fn git_file() -> String {
        format!("{WORKSPACE_MARKER}/git.toml")
    }

    fn known() -> BTreeSet<String> {
        match defaults_table() {
            Ok(table) => known_paths(&table),
            Err(error) => panic!("the built-in defaults must parse: {error}"),
        }
    }

    #[test]
    fn the_defaults_are_the_schema() -> TestResult {
        let known = known();
        for path in [
            "version",
            "workspace.name",
            "tools.default_timeout_ms",
            "coverage.minimum_percent",
            "permissions.mode",
            "git.history",
            "providers.max_retries",
        ] {
            assert!(known.contains(path), "{path} is missing from the schema");
        }
        Ok(())
    }

    #[test]
    fn an_unknown_key_names_the_file_the_line_and_the_key() -> TestResult {
        let text = "\n[git]\nhistory = \"merge\"\nhistroy = \"merge\"\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("an unknown key must fail");
        };
        let rendered = error.to_string();
        assert!(rendered.contains(&git_file()), "{rendered}");
        assert!(rendered.contains(":4:"), "{rendered}");
        assert!(rendered.contains("git.histroy"), "{rendered}");
        Ok(())
    }

    #[test]
    fn an_unknown_key_in_an_inline_table_names_the_file_and_the_line() -> TestResult {
        // The key sits inside the braces on the assignment's line. Before the
        // inline scan it was reported with no line at all.
        let text = "\n\ngit = { history = \"merge\", bogus = 1 }\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("an unknown key inside an inline table must fail");
        };
        let rendered = error.to_string();
        assert!(rendered.contains(&git_file()), "{rendered}");
        assert!(rendered.contains(":3:"), "{rendered}");
        assert!(rendered.contains("git.bogus"), "{rendered}");
        assert_eq!(error.line(), Some(3), "{rendered}");
        Ok(())
    }

    #[test]
    fn an_unknown_table_is_also_an_unknown_key() -> TestResult {
        let text = "[gti]\nhistory = \"merge\"\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("an unknown table must fail");
        };
        assert!(error.to_string().contains("gti"), "{error}");
        Ok(())
    }

    #[test]
    fn a_known_open_map_accepts_any_child() -> TestResult {
        let text = "[tools.backends]\nshell = \"shell\"\nnot_a_tool = \"native\"\n";
        Document::parse(Origin::file("tools.toml"), text, &known())?;
        Ok(())
    }

    #[test]
    fn an_unknown_field_inside_an_open_map_entry_is_invalid() -> TestResult {
        // The open map admits any child name, but the entry type is closed: a
        // typo inside it is caught by the deserialize pass, not by the
        // known-path walk.
        let text = "[providers.catalog.groq]\nkind = \"openai\"\nbogus = 1\n";
        let Err(error) = Document::parse(Origin::file("providers.toml"), text, &known()) else {
            panic!("an unknown field inside an entry must fail");
        };
        assert!(
            matches!(&error, ConfigError::Invalid { .. }),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_wrong_type_is_invalid_and_names_the_line() -> TestResult {
        let text = "[git]\nhistory = 3\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("a wrong type must fail");
        };
        assert!(
            matches!(&error, ConfigError::Invalid { line, .. } if line.number() == Some(2)),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_bad_enumeration_value_is_invalid() -> TestResult {
        let text = "[git]\nhistory = \"fast-forward\"\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("an unknown variant must fail");
        };
        assert!(matches!(error, ConfigError::Invalid { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn a_syntax_error_names_the_line() -> TestResult {
        let text = "[git\nhistory = 1\n";
        let Err(error) = Document::parse(Origin::file(git_file()), text, &known()) else {
            panic!("malformed TOML must fail");
        };
        assert!(matches!(error, ConfigError::Syntax { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn comments_and_quoted_hashes_do_not_confuse_the_locator() {
        let text = "[workspace]\nname = \"a # b\" # trailing\n";
        assert_eq!(locate_key(text, "workspace.name"), Some(2));
    }
}
