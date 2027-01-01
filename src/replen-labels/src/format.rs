//! The registry file: a declared subset of TOML, read strictly.
//!
//! `labels.toml` under the marker is the first real example of this format, and this module
//! is the only reader of it. It is a *subset* of TOML on purpose, and the
//! subset is small enough to state in full:
//!
//! - comments run from `#` to the end of a line, outside strings;
//! - one `version = <integer>` at the top level, and it must be
//!   [`Registry::FORMAT_VERSION`](crate::replen_labels::Registry::FORMAT_VERSION);
//! - table headers of the form `[terms.<key>.<value>]`, one per term;
//! - inside a term, `name = "string"` or `name = ["a", "b"]`, one per line;
//! - strings are double-quoted, with `\"`, `\\`, `\n` and `\t` as the only
//!   escapes.
//!
//! Anything else is refused with the line number, not silently skipped. That is
//! the difference between a format and a pile of text that happens to parse: an
//! unknown field in a registry is a governance decision someone believed they
//! had made, and dropping it would make the file lie about itself.
//!
//! The reader does not depend on the `toml` crate. A dependency is a plan
//! amendment (`exclusive: [Cargo.toml, Cargo.lock]`) and this item does not own
//! one, so the subset is parsed here, in the crate that owns the format, with
//! the refusals the format needs. A file this reader accepts is a file the
//! `toml` crate would also accept; the converse is not true, and that is the
//! point.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::replen_labels::entry::{Cardinality, Owner, Scope, Status, TermSpec};
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{Key, Name};
use crate::replen_labels::registry::Registry;

/// A value the subset admits.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Value {
    /// `name = "text"`
    Text(String),
    /// `name = ["a", "b"]`
    List(Vec<String>),
    /// `name = 1`
    Number(i64),
}

/// One `[terms.<key>.<value>]` block.
struct Table {
    path: Vec<String>,
    line: usize,
    /// The fields of the table, each with the line it was written on.
    fields: BTreeMap<String, (Value, usize)>,
}

/// Read a registry file into term descriptions.
///
/// The terms are returned rather than a [`Registry`] so that a caller decides
/// whether to load them into a fresh registry or add them to an existing one;
/// [`load`] is the common case.
///
/// # Errors
///
/// [`LabelError::Unsupported`] when the file declares no version or a version
/// other than [`Registry::FORMAT_VERSION`], and whatever `scan` and `term`
/// report for a malformed table or field.
pub fn parse(text: &str) -> Result<Vec<TermSpec>, LabelError> {
    let (version, tables) = scan(text)?;
    let declared = version.ok_or_else(|| LabelError::Unsupported {
        line: 1,
        message: String::from(
            "the file declares no `version`: a registry file starts with `version = 1`",
        ),
    })?;
    if declared != i64::from(Registry::FORMAT_VERSION) {
        return Err(LabelError::Unsupported {
            line: 1,
            message: format!(
                "the file declares version {declared}; this build reads version {}",
                Registry::FORMAT_VERSION
            ),
        });
    }
    tables.into_iter().map(term).collect()
}

/// Read a registry file into a registry.
///
/// # Errors
///
/// [`parse`]'s refusals, and [`Registry::load`]'s for the terms it registers:
/// a collision, a malformed alias, a canonical term missing its parts, or an
/// edge that names a term the file does not declare.
pub fn load(text: &str) -> Result<Registry, LabelError> {
    let mut registry = Registry::new();
    registry.load(parse(text)?)?;
    Ok(registry)
}

/// Render a registry as a file this module reads back.
///
/// Stable order, so a file regenerated from an unchanged registry is
/// byte-identical: keys in layer order, terms by value inside a key, and only
/// the fields that differ from the defaults.
#[must_use]
pub fn render(registry: &Registry) -> String {
    let mut out = String::from(HEADER);
    let _ = writeln!(out, "version = {}", Registry::FORMAT_VERSION);
    let mut entries: Vec<_> = registry.entries().collect();
    entries.sort_by_key(|entry| {
        let rank = Key::ALL
            .iter()
            .position(|key| *key == entry.key())
            .unwrap_or(Key::ALL.len());
        (rank, entry.value().to_owned())
    });
    for entry in entries {
        out.push('\n');
        let _ = writeln!(out, "[terms.{}.{}]", entry.key(), entry.value());
        if let Some(definition) = entry.definition() {
            let _ = writeln!(out, "definition = {}", quote(definition));
        }
        if entry.status() != Status::Proposed {
            let _ = writeln!(out, "status = {}", quote(entry.status().tag()));
        }
        if entry.scope() != Scope::Workspace {
            let _ = writeln!(out, "scope = {}", quote(entry.scope().tag()));
        }
        if *entry.owner() != Owner::Unclaimed {
            let _ = writeln!(out, "owner = {}", quote(&entry.owner().tag()));
        }
        if entry.cardinality() != Cardinality::One {
            let _ = writeln!(out, "cardinality = {}", quote(entry.cardinality().tag()));
        }
        if !entry.aliases().is_empty() {
            let _ = writeln!(out, "aliases = {}", list(entry.aliases()));
        }
        if !entry.examples().is_empty() {
            let _ = writeln!(out, "examples = {}", list(entry.examples()));
        }
        if let Some(successor) = entry.replaced_by().and_then(|id| registry.entry(id)) {
            let _ = writeln!(
                out,
                "replaced_by = {}",
                quote(&successor.name().to_string())
            );
        }
    }
    out
}

/// The comment block a rendered file starts with.
const HEADER: &str = "\
# The label registry.
#
# Three layers, and the boundary between them is the point:
#
#   core     kind, audience, doc_status, language, project, origin,
#            confidence, state. Derived or human-set only: a model writing one
#            is refused, and the refusal is a type rather than a check.
#   curated  category, domain, subsystem, doc_kind. A model selects from these
#            and may propose a new one, which starts proposed.
#   open     tag/<slug>. A model may create these immediately in session or
#            project scope.
#
# A canonical term has a definition and at least two examples, and the registry
# refuses one that does not. A duplicate proposal becomes an alias of the term
# that already says it, never a second label. A merge retires the term it
# absorbs and points `replaced_by` at the successor, so history is an edge and
# never a delete.
#
# Read by `crates/replen-labels/src/format.rs`, which accepts a declared subset of
# TOML and refuses anything outside it by line.

";

/// Render one string as a TOML basic string.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Render a list of strings on one line.
fn list(items: &[String]) -> String {
    let rendered: Vec<String> = items.iter().map(|item| quote(item)).collect();
    format!("[{}]", rendered.join(", "))
}

/// Read the top-level version and the term tables.
fn scan(text: &str) -> Result<(Option<i64>, Vec<Table>), LabelError> {
    let mut version = None;
    let mut tables: Vec<Table> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let content = strip_comment(raw).trim();
        if content.is_empty() {
            continue;
        }
        if content.starts_with('[') {
            tables.push(Table {
                path: table_path(content, line)?,
                line,
                fields: BTreeMap::new(),
            });
            continue;
        }
        let (name, value) = pair(content, line)?;
        if let Some(table) = tables.last_mut() {
            if table.fields.insert(name.clone(), (value, line)).is_some() {
                return Err(LabelError::Unsupported {
                    line,
                    message: format!("`{name}` is set twice in one term"),
                });
            }
        } else {
            if name != "version" {
                return Err(LabelError::Unsupported {
                    line,
                    message: format!(
                        "`{name}` is a top-level key; the only one the format accepts is \
                             `version`"
                    ),
                });
            }
            match value {
                Value::Number(number) => version = Some(number),
                _ => {
                    return Err(LabelError::Unsupported {
                        line,
                        message: String::from("`version` is an integer"),
                    });
                }
            }
        }
    }
    Ok((version, tables))
}

/// Drop a trailing comment, respecting strings.
fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '#' if !in_string => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Read `[a.b.c]` as a path.
fn table_path(content: &str, line: usize) -> Result<Vec<String>, LabelError> {
    let inner = content
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(|| LabelError::Syntax {
            line,
            message: String::from("a table header is `[a.b.c]` on one line"),
        })?;
    let path: Vec<String> = inner
        .split('.')
        .map(|part| part.trim().to_owned())
        .collect();
    let bad = path.iter().any(|part| {
        part.is_empty()
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    });
    if bad {
        return Err(LabelError::Syntax {
            line,
            message: format!("`[{inner}]` is not a table path"),
        });
    }
    Ok(path)
}

/// Read `name = value`.
fn pair(content: &str, line: usize) -> Result<(String, Value), LabelError> {
    let syntax = |message: String| LabelError::Syntax { line, message };
    let Some((name, rest)) = content.split_once('=') else {
        return Err(syntax(String::from(
            "a line is `name = value`, a table header, or a comment",
        )));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(syntax(String::from("the name before `=` is empty")));
    }
    let (value, rest) = read_value(rest.trim()).map_err(syntax)?;
    if !rest.trim().is_empty() {
        return Err(syntax(format!(
            "trailing text after the value: `{}`",
            rest.trim()
        )));
    }
    Ok((name.to_owned(), value))
}

/// Read one value and return it with the text after it.
fn read_value(text: &str) -> Result<(Value, &str), String> {
    if text.starts_with('"') {
        let (read, rest) = read_string(text)?;
        return Ok((Value::Text(read), rest));
    }
    if text.starts_with('[') {
        let (read, rest) = read_array(text)?;
        return Ok((Value::List(read), rest));
    }
    let end = text
        .find(|character: char| !character.is_ascii_digit() && character != '-')
        .unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    if digits.is_empty() {
        return Err(format!("`{text}` is not a string, a list or an integer"));
    }
    let number = digits
        .parse::<i64>()
        .map_err(|_| format!("`{digits}` is not an integer"))?;
    Ok((Value::Number(number), rest))
}

/// Read one basic string and return it with the text after the closing quote.
fn read_string(text: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut characters = text.char_indices();
    if !matches!(characters.next(), Some((_, '"'))) {
        return Err(String::from("a string starts with `\"`"));
    }
    while let Some((index, character)) = characters.next() {
        match character {
            '"' => return Ok((out, &text[index + 1..])),
            '\\' => {
                let Some((_, escape)) = characters.next() else {
                    return Err(String::from("a string ends in a lone backslash"));
                };
                match escape {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => return Err(format!("`\\{other}` is not an escape the format reads")),
                }
            }
            other => out.push(other),
        }
    }
    Err(String::from("a string is not closed on its line"))
}

/// Read a list of strings, which must fit on one line.
fn read_array(text: &str) -> Result<(Vec<String>, &str), String> {
    let mut items = Vec::new();
    let mut rest = text
        .strip_prefix('[')
        .ok_or_else(|| String::from("a list starts with `[`"))?
        .trim_start();
    loop {
        if let Some(tail) = rest.strip_prefix(']') {
            return Ok((items, tail));
        }
        if !rest.starts_with('"') {
            return Err(String::from(
                "a list holds strings, and a list ends on the line it starts on",
            ));
        }
        let (item, tail) = read_string(rest)?;
        items.push(item);
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail.trim_start();
            continue;
        }
        if rest.starts_with(']') {
            continue;
        }
        return Err(String::from("a list separates its items with `,`"));
    }
}

/// Turn one table into a term description.
fn term(table: Table) -> Result<TermSpec, LabelError> {
    let Table { path, line, fields } = table;
    let shape = || LabelError::Unsupported {
        line,
        message: format!(
            "`[{}]` is not a term: a term is `[terms.<key>.<value>]`",
            path.join(".")
        ),
    };
    if path.len() != 3 || path[0] != "terms" {
        return Err(shape());
    }
    let key = Key::parse(&path[1])?;
    let name = Name::new(key, path[2].clone())?;
    let mut spec = TermSpec::new(name);
    for (field, (value, line)) in fields {
        spec = match (field.as_str(), value) {
            ("definition", Value::Text(text)) => spec.with_definition(text),
            ("status", Value::Text(text)) => {
                spec.with_status(text_enum(&text, line, "status", Status::from_tag)?)
            }
            ("scope", Value::Text(text)) => {
                spec.in_scope(text_enum(&text, line, "scope", Scope::from_tag)?)
            }
            ("owner", Value::Text(text)) => spec.owned_by(Owner::parse(&text)?),
            ("cardinality", Value::Text(text)) => spec.with_cardinality(text_enum(
                &text,
                line,
                "cardinality",
                Cardinality::from_tag,
            )?),
            ("parent", Value::Text(text)) => spec.with_parent(Name::parse(&text)?),
            ("replaced_by", Value::Text(text)) => spec.replaced_by(Name::parse(&text)?),
            ("aliases", Value::List(items)) => spec.with_aliases(items),
            ("examples", Value::List(items)) => spec.with_examples(items),
            (other, _) => {
                return Err(LabelError::Unsupported {
                    line,
                    message: format!(
                        "`{other}` is not a term field: a term sets definition, status, scope, \
                         owner, cardinality, parent, aliases, examples and replaced_by"
                    ),
                });
            }
        };
    }
    Ok(spec)
}

/// Read one of the closed vocabularies a term field holds.
fn text_enum<T>(
    text: &str,
    line: usize,
    field: &str,
    read: fn(&str) -> Option<T>,
) -> Result<T, LabelError> {
    read(text).ok_or_else(|| LabelError::Unsupported {
        line,
        message: format!("`{text}` is not a {field} this build knows"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_labels::entry::Status;

    /// A document with one term, so a test can change one line of it.
    fn document(term: &str) -> String {
        format!("version = 1\n\n{term}")
    }

    #[test]
    fn a_term_with_its_fields_is_read() -> Result<(), LabelError> {
        let specs = parse(&document(
            "[terms.category.retrieval]\n\
             definition = \"Finding the notes that answer a question.\"\n\
             status = \"canonical\"\n\
             owner = \"human:alice\"\n\
             cardinality = \"many\"\n\
             aliases = [\"search\", \"lookup\"]\n\
             examples = [\"a search\", \"a rerank\"]\n",
        ))?;
        assert_eq!(specs.len(), 1);
        let spec = &specs[0];
        assert_eq!(spec.name().to_string(), "category/retrieval");
        assert_eq!(
            spec.definition.as_deref(),
            Some("Finding the notes that answer a question.")
        );
        assert_eq!(spec.status, Status::Canonical);
        assert_eq!(spec.owner, Owner::Human(String::from("alice")));
        assert_eq!(spec.cardinality, Some(Cardinality::Many));
        assert_eq!(spec.aliases, ["search", "lookup"]);
        assert_eq!(spec.examples.len(), 2);
        Ok(())
    }

    #[test]
    fn a_hash_inside_a_string_is_not_a_comment() -> Result<(), LabelError> {
        let specs = parse(&document(
            "[terms.tag.gate]\n\
             definition = \"the # sign and a `code` span\"  # and this is a comment\n",
        ))?;
        assert_eq!(
            specs[0].definition.as_deref(),
            Some("the # sign and a `code` span")
        );
        Ok(())
    }

    #[test]
    fn an_unknown_field_is_refused_with_its_line() {
        let error = parse(&document(
            "[terms.tag.gate]\n\
             definition = \"a gate\"\n\
             colour = \"red\"\n",
        ));
        assert!(
            matches!(&error, Err(LabelError::Unsupported { line: 5, .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_table_that_is_not_a_term_is_refused() {
        for text in [
            "version = 1\n\n[facets.audience]\ndefinition = \"x\"\n",
            "version = 1\n\n[terms.audience]\ndefinition = \"x\"\n",
            "version = 1\n\n[terms.nope.thing]\ndefinition = \"x\"\n",
            "version = 1\n\n[terms.audience.Public]\ndefinition = \"x\"\n",
        ] {
            assert!(parse(text).is_err(), "`{text}` was accepted");
        }
    }

    #[test]
    fn a_version_this_build_does_not_read_is_refused() {
        assert!(parse("version = 2\n").is_err());
        assert!(parse("[terms.tag.gate]\ndefinition = \"x\"\n").is_err());
        assert!(parse("version = \"1\"\n").is_err());
    }

    #[test]
    fn a_value_that_spans_a_line_is_refused() {
        let error = parse(&document(
            "[terms.tag.gate]\n\
             examples = [\n\
               \"one\",\n\
             ]\n",
        ));
        assert!(error.is_err(), "a multi-line list was accepted");
    }

    #[test]
    fn an_escape_round_trips_through_render() -> Result<(), LabelError> {
        let text = document(
            "[terms.tag.gate]\n\
             definition = \"a \\\"quoted\\\" word, a \\\\ and a \\t tab\"\n",
        );
        let specs = parse(&text)?;
        assert_eq!(
            specs[0].definition.as_deref(),
            Some("a \"quoted\" word, a \\ and a \t tab")
        );
        let mut registry = Registry::new();
        registry.load(specs)?;
        let rendered = render(&registry);
        let reloaded = load(&rendered)?;
        assert_eq!(
            reloaded
                .entries()
                .next()
                .and_then(|entry| entry.definition().map(str::to_owned)),
            Some(String::from("a \"quoted\" word, a \\ and a \t tab"))
        );
        Ok(())
    }

    #[test]
    fn a_duplicate_field_in_one_term_is_refused() {
        let error = parse(&document(
            "[terms.tag.gate]\n\
             definition = \"a\"\n\
             definition = \"b\"\n",
        ));
        assert!(
            matches!(&error, Err(LabelError::Unsupported { line: 5, .. })),
            "unexpected: {error:?}"
        );
    }
}
