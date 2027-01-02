//! YAML frontmatter, parsed for reading and kept whole for writing.
//!
//! # Why this is not a YAML library
//!
//! Two reasons, and the second is the one that decides it.
//!
//! A note's frontmatter is a *small* subset in practice - scalars, inline
//! lists, block lists, a nested map once in a while - and a full YAML parser
//! would be a manifest change this item does not own. More importantly, a YAML
//! library hands back a `Map<String, Value>`: the key order is gone, the
//! comments are gone, the quoting is gone, and the whitespace after each colon
//! is gone. Rendering that map writes a different file. ADR-0006 makes the note
//! the source of truth, so the parser here is lossless by construction: it
//! keeps the key as written, the colon, the value text as written, and the
//! terminator, and renders from those parts. A key that is renamed through the
//! API of a later item is the only thing that rebuilds a line.
//!
//! # What a line can be
//!
//! Inside the `---` fences, a line is one of four things, and the fourth is a
//! refusal:
//!
//! - `key: value`, where the colon is the first one on the line;
//! - a `- item` line, which belongs to the key above it;
//! - an indented line, which belongs to the key above it and makes its value
//!   "not modelled" rather than a list;
//! - a `#` comment or a blank line, both of which are kept as they are;
//! - anything else is [`NoteDefect::FrontmatterLine`], because a note whose
//!   frontmatter does not parse is a note whose `visibility` cannot be trusted,
//!   and the layout rule is enforced from `visibility`.
//!
//! # Duplicate keys are refused
//!
//! YAML says the last duplicate wins. For a note that is the wrong answer: the
//! reader sees one value and the tool reads another, and the note is not wrong
//! in a way anyone can see. Refusing names both lines, and the fix is deleting
//! one of them.

use super::line::Line;
use crate::replen_vault::error::NoteDefect;

/// The opening and closing fences and everything between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    open: Line,
    nodes: Vec<Node>,
    close: Line,
}

/// One line of the frontmatter block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A `key: value` line and the lines that continue it.
    Entry(Entry),
    /// A `#` comment, kept where the author put it.
    Comment(Line),
    /// A blank line, kept where the author put it.
    Blank(Line),
}

/// One key, its value, and the raw text that produced both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    key: String,
    key_raw: String,
    value_raw: String,
    value: Value,
    line: usize,
    continuation: Vec<Line>,
    ending: String,
}

/// What a value is, for the code that reads it.
///
/// The variants are the shapes a note actually uses. [`Value::Other`] is not a
/// failure: it is a shape this parser does not model (a nested map, a block
/// scalar), which is legal YAML and legal Obsidian, and which renders exactly
/// because its raw text is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `key:` with nothing after it.
    Empty,
    /// A single scalar, unquoted and without a trailing comment.
    Scalar(String),
    /// `key: [a, b]`.
    Inline(Vec<String>),
    /// A `- item` list under the key.
    Block(Vec<String>),
    /// A shape this parser does not model.
    Other,
}

impl Entry {
    /// The key, unquoted and trimmed.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The key exactly as written, before the colon.
    #[must_use]
    pub fn key_raw(&self) -> &str {
        &self.key_raw
    }

    /// Everything after the colon on the key's own line, exactly.
    #[must_use]
    pub fn value_raw(&self) -> &str {
        &self.value_raw
    }

    /// The parsed value.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }

    /// The line the key is on, 1-based, counted from the start of the file.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The `- item` or indented lines that follow the key.
    #[must_use]
    pub fn continuation(&self) -> &[Line] {
        &self.continuation
    }

    /// The key and its value, rebuilt from the parts.
    ///
    /// This is what makes the round trip a property of the parser rather than
    /// of a stored copy: the line is `key_raw + ":" + value_raw + terminator`,
    /// so a parser that mislocated the colon would render a different line.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(self.key_raw.len() + self.value_raw.len() + 1);
        out.push_str(&self.key_raw);
        out.push(':');
        out.push_str(&self.value_raw);
        out
    }

    /// The terminator of the line the key is on.
    #[must_use]
    pub fn ending(&self) -> &str {
        &self.ending
    }
}

impl Frontmatter {
    /// The `key: value` entries, in the order the note declares them.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.nodes.iter().filter_map(|node| match node {
            Node::Entry(entry) => Some(entry),
            Node::Comment(_) | Node::Blank(_) => None,
        })
    }

    /// The keys, in declaration order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries().map(Entry::key)
    }

    /// The entry for `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries().find(|entry| entry.key == key)
    }

    /// The scalar value of `key`, when it is one.
    #[must_use]
    pub fn scalar(&self, key: &str) -> Option<&str> {
        match self.get(key)?.value() {
            Value::Scalar(text) => Some(text),
            Value::Empty | Value::Inline(_) | Value::Block(_) | Value::Other => None,
        }
    }

    /// The list value of `key`, whether inline or block, empty when it is not
    /// a list.
    #[must_use]
    pub fn list(&self, key: &str) -> Vec<&str> {
        match self.get(key).map(Entry::value) {
            Some(Value::Inline(items) | Value::Block(items)) => {
                items.iter().map(String::as_str).collect()
            }
            Some(Value::Empty | Value::Scalar(_) | Value::Other) | None => Vec::new(),
        }
    }

    /// How many lines the block occupies, fences included.
    #[must_use]
    pub fn line_count(&self) -> usize {
        let inner: usize = self
            .nodes
            .iter()
            .map(|node| match node {
                Node::Entry(entry) => 1 + entry.continuation.len(),
                Node::Comment(_) | Node::Blank(_) => 1,
            })
            .sum();
        2 + inner
    }

    /// The block's lines in order: entries, comments and blanks as written.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The opening `---` line, exactly.
    #[must_use]
    pub const fn open(&self) -> &Line {
        &self.open
    }

    /// The closing `---` line, exactly.
    #[must_use]
    pub const fn close(&self) -> &Line {
        &self.close
    }

    /// The block exactly as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(64 * self.nodes.len());
        out.push_str(self.open.raw());
        for node in &self.nodes {
            match node {
                Node::Entry(entry) => {
                    out.push_str(&entry.render());
                    out.push_str(entry.ending());
                    for line in &entry.continuation {
                        out.push_str(line.raw());
                    }
                }
                Node::Comment(line) | Node::Blank(line) => out.push_str(line.raw()),
            }
        }
        out.push_str(self.close.raw());
        out
    }
}

/// Parse the frontmatter at the start of `lines`.
///
/// `lines` is the whole note. Returns the block and how many lines it consumed,
/// or `None` when the note does not open with `---`. The first line is allowed
/// a leading byte-order mark, which is kept in the raw text and ignored for the
/// decision, because a note saved by a Windows editor has one and losing the
/// frontmatter over it would be a surprise.
pub(super) fn parse(lines: &[Line]) -> Result<Option<(Frontmatter, usize)>, NoteDefect> {
    let Some(first) = lines.first() else {
        return Ok(None);
    };
    let opening = first
        .text()
        .strip_prefix('\u{feff}')
        .unwrap_or_else(|| first.text());
    if opening.trim_end() != "---" {
        return Ok(None);
    }

    let mut nodes: Vec<Node> = Vec::new();
    let mut seen: Vec<(String, usize)> = Vec::new();

    for (offset, line) in lines.iter().enumerate().skip(1) {
        let number = offset + 1;
        let text = line.text();

        if text.trim_end() == "---" {
            let frontmatter = Frontmatter {
                open: first.clone(),
                nodes,
                close: line.clone(),
            };
            return Ok(Some((frontmatter, number)));
        }

        if text.trim().is_empty() {
            nodes.push(Node::Blank(line.clone()));
            continue;
        }
        if text.trim_start().starts_with('#') {
            nodes.push(Node::Comment(line.clone()));
            continue;
        }

        let indented = text.starts_with(' ') || text.starts_with('\t');
        if indented || is_list_item(text) {
            let Some(Node::Entry(entry)) = nodes.last_mut() else {
                return Err(NoteDefect::FrontmatterLine {
                    line: number,
                    found: text.to_owned(),
                });
            };
            entry.continuation.push(line.clone());
            continue;
        }

        let Some(colon) = text.find(':') else {
            return Err(NoteDefect::FrontmatterLine {
                line: number,
                found: text.to_owned(),
            });
        };
        let key_raw = &text[..colon];
        let key = unquote(key_raw.trim());
        if key.is_empty() {
            return Err(NoteDefect::FrontmatterLine {
                line: number,
                found: text.to_owned(),
            });
        }
        if let Some((_, first_line)) = seen.iter().find(|(declared, _)| *declared == key) {
            return Err(NoteDefect::DuplicateKey {
                line: number,
                key,
                first: *first_line,
            });
        }
        seen.push((key.clone(), number));

        nodes.push(Node::Entry(Entry {
            key,
            key_raw: key_raw.to_owned(),
            value_raw: text[colon + 1..].to_owned(),
            value: value_of(&text[colon + 1..]),
            line: number,
            continuation: Vec::new(),
            ending: line.ending().to_owned(),
        }));
    }

    Err(NoteDefect::UnterminatedFrontmatter { line: 1 })
}

/// Whether a line is a `- item` at any indentation.
fn is_list_item(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed == "-" || trimmed.starts_with("- ")
}

/// The value a raw value text describes.
fn value_of(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Value::Empty;
    }
    if let Some(inner) = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return Value::Inline(split_inline_list(inner));
    }
    if trimmed.starts_with('{') || trimmed.starts_with('|') || trimmed.starts_with('>') {
        return Value::Other;
    }
    Value::Scalar(unquote(strip_comment(trimmed).trim()))
}

/// Split the inside of `[a, "b, c"]` on the commas that are not quoted.
fn split_inline_list(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for character in inner.chars() {
        match (quote, character) {
            (Some(open), character) if character == open => {
                quote = None;
                current.push(character);
            }
            (None, '"' | '\'') => {
                quote = Some(character);
                current.push(character);
            }
            (None, ',') => {
                items.push(current.trim().to_owned());
                current.clear();
            }
            (Some(_) | None, character) => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        items.push(current.trim().to_owned());
    }

    items
        .into_iter()
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// Remove a trailing ` # comment` from a value.
fn strip_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'#' if index > 0 && bytes[index - 1] == b' ' => return &text[..index],
                _ => {}
            },
        }
        index += 1;
    }
    text
}

/// Remove matching surrounding quotes.
fn unquote(text: &str) -> String {
    let trimmed = text.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = trimmed
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner.to_owned();
        }
    }
    trimmed.to_owned()
}

/// Finish the entries whose value is a block list.
///
/// Done after the scan because a key's value shape depends on the lines that
/// follow it, which the scan has not seen yet when it builds the entry.
pub(super) fn classify_continuations(frontmatter: &mut Frontmatter) {
    for node in &mut frontmatter.nodes {
        let Node::Entry(entry) = node else {
            continue;
        };
        if entry.continuation.is_empty() {
            continue;
        }
        let mut items = Vec::new();
        let mut all_items = true;
        for line in &entry.continuation {
            let trimmed = line.text().trim();
            let item = trimmed
                .strip_prefix("- ")
                .map(str::trim)
                .or_else(|| if trimmed == "-" { Some("") } else { None });
            if let Some(item) = item {
                items.push(unquote(item));
            } else {
                all_items = false;
                break;
            }
        }
        entry.value = if all_items {
            Value::Block(items.into_iter().filter(|item| !item.is_empty()).collect())
        } else {
            Value::Other
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_vault::parse::line::split;

    fn frontmatter(text: &str) -> Result<Frontmatter, NoteDefect> {
        let lines = split(text);
        match parse(&lines)? {
            Some((mut block, _)) => {
                classify_continuations(&mut block);
                Ok(block)
            }
            None => Err(NoteDefect::UnterminatedFrontmatter { line: 1 }),
        }
    }

    #[test]
    fn a_note_without_frontmatter_has_none() -> Result<(), NoteDefect> {
        let lines = split("# Title\n");
        assert!(parse(&lines)?.is_none());
        Ok(())
    }

    #[test]
    fn scalars_lists_and_comments_are_read() -> Result<(), NoteDefect> {
        let block = frontmatter(
            "---\ntitle: A note\nvisibility: public\ntags:\n  - one\n  - two\n\
             counts: [1, 2]\n# a comment\n\nempty:\n---\n",
        )?;
        assert_eq!(block.scalar("title"), Some("A note"));
        assert_eq!(block.scalar("visibility"), Some("public"));
        assert_eq!(block.list("tags"), vec!["one", "two"]);
        assert_eq!(block.list("counts"), vec!["1", "2"]);
        assert_eq!(block.scalar("empty"), None);
        assert_eq!(
            block.keys().collect::<Vec<_>>(),
            vec!["title", "visibility", "tags", "counts", "empty"]
        );
        Ok(())
    }

    #[test]
    fn a_trailing_comment_is_not_part_of_the_value() -> Result<(), NoteDefect> {
        let block = frontmatter("---\ntitle: A note  # why\nurl: https://x#y\n---\n")?;
        assert_eq!(block.scalar("title"), Some("A note"));
        assert_eq!(block.scalar("url"), Some("https://x#y"));
        Ok(())
    }

    #[test]
    fn quoting_is_removed_from_the_value_but_not_from_the_raw_text() -> Result<(), NoteDefect> {
        let block = frontmatter("---\ntitle: \"A: note\"\n---\n")?;
        assert_eq!(block.scalar("title"), Some("A: note"));
        let entry = block
            .get("title")
            .ok_or(NoteDefect::UnterminatedFrontmatter { line: 1 })?;
        assert_eq!(entry.value_raw(), " \"A: note\"");
        Ok(())
    }

    #[test]
    fn the_block_renders_exactly_what_it_read() -> Result<(), NoteDefect> {
        let text = "---\ntitle:   A note   \ntags:\n  - one\n# kept\n\nlast: yes\n---\n";
        let block = frontmatter(text)?;
        assert_eq!(block.render(), text);
        Ok(())
    }

    #[test]
    fn an_unterminated_block_is_refused_at_line_one() {
        let lines = split("---\ntitle: A note\n");
        let error = parse(&lines);
        assert!(
            matches!(error, Err(NoteDefect::UnterminatedFrontmatter { line: 1 })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_line_that_is_not_a_pair_names_itself() {
        let lines = split("---\ntitle: A note\njust words\n---\n");
        let error = parse(&lines);
        assert!(
            matches!(error, Err(NoteDefect::FrontmatterLine { line: 3, .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_duplicate_key_names_both_lines() {
        let lines = split("---\nstatus: a\nstatus: b\n---\n");
        let error = parse(&lines);
        assert!(
            matches!(
                error,
                Err(NoteDefect::DuplicateKey {
                    line: 3,
                    first: 2,
                    ..
                })
            ),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_nested_map_is_kept_and_called_other() -> Result<(), NoteDefect> {
        let block = frontmatter("---\nmeta:\n  owner: fluffy\n---\n")?;
        assert_eq!(block.get("meta").map(Entry::value), Some(&Value::Other));
        Ok(())
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_frontmatter() -> Result<(), NoteDefect> {
        let block = frontmatter("\u{feff}---\ntitle: A\n---\n")?;
        assert_eq!(block.scalar("title"), Some("A"));
        Ok(())
    }
}
