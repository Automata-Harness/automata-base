//! What a line of prose means: links, embeds, tags, and the code that is none
//! of those.
//!
//! # The four things that matter
//!
//! - `[[Note]]`, `[[Note|alias]]`, `[[Note#Heading]]`, `[[Note#^block]]` and
//!   the same-note forms `[[#Heading]]` and `[[#^block]]`. The alias is
//!   whatever follows the first `|`; the anchor is whatever follows the first
//!   `#` in the target half, and it is a block id exactly when it starts with
//!   `^`. Those two separators are why this cannot be a `split_once` on each in
//!   a fixed order: `[[A|b#c]]` is a link to `A` with the alias `b#c`, and
//!   `[[A#b|c]]` is a link to the heading `b` in `A` with the alias `c`.
//! - `![[Note]]`, the same link, embedded. The `!` is what distinguishes "show
//!   me a link" from "show me the thing", and a vault exporter that confuses
//!   them publishes the wrong half of a note.
//! - `#tag` and `#nested/tag`, inline. A tag starts at a word boundary and
//!   cannot be all digits, because `#1` is a heading or a number, never a tag.
//! - `` `code` ``, which suppresses all three of the above inside it. A note
//!   that documents the wikilink syntax is the first note a naive scanner
//!   breaks.
//!
//! # Escapes
//!
//! A backslash escapes the next character, so `\[[not a link]]` is text. This
//! is `CommonMark`'s rule and Obsidian's, and it is the only way a note can talk
//! about a link without creating one.
//!
//! # What is not here
//!
//! Emphasis, strikethrough, HTML and tables. They are display syntax: they
//! change how a note looks, not what it says about the code, and nothing in the
//! knowledge layer reads them. The text between them is preserved as
//! [`Inline::Text`], which is what a caller that wants the words gets.

use core::fmt;

/// A `[[...]]` link.
///
/// Every part is optional except the target, because every part is optional in
/// the format: `[[#Heading]]` names a heading in the same note and has no
/// target at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wikilink {
    target: String,
    heading: Option<String>,
    block: Option<String>,
    alias: Option<String>,
}

impl Wikilink {
    /// Parse the inside of `[[...]]`.
    #[must_use]
    pub fn parse(inner: &str) -> Self {
        let (link, alias) = match inner.split_once('|') {
            Some((link, alias)) => (link, Some(alias.to_owned())),
            None => (inner, None),
        };

        let (target, anchor) = match link.split_once('#') {
            Some((target, anchor)) => (target, Some(anchor)),
            None => (link, None),
        };

        let (heading, block) = anchor.map_or((None, None), |anchor| {
            anchor.strip_prefix('^').map_or_else(
                || (Some(anchor.trim().to_owned()), None),
                |block| (None, Some(block.trim().to_owned())),
            )
        });

        Self {
            target: target.trim().to_owned(),
            heading: heading.filter(|text| !text.is_empty()),
            block: block.filter(|text| !text.is_empty()),
            alias,
        }
    }

    /// The note the link names, empty when it names the note it is in.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The heading the link names, when it names one.
    #[must_use]
    pub fn heading(&self) -> Option<&str> {
        self.heading.as_deref()
    }

    /// The block id the link names, when it names one.
    #[must_use]
    pub fn block(&self) -> Option<&str> {
        self.block.as_deref()
    }

    /// The display text, when the author gave one.
    #[must_use]
    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    /// Whether the link names a place in its own note rather than another one.
    #[must_use]
    pub const fn is_local(&self) -> bool {
        self.target.is_empty()
    }

    /// The link as it was written, which is what an error message quotes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut inner = String::new();
        inner.push_str(&self.target);
        if let Some(heading) = &self.heading {
            inner.push('#');
            inner.push_str(heading);
        }
        if let Some(block) = &self.block {
            inner.push_str("#^");
            inner.push_str(block);
        }
        if let Some(alias) = &self.alias {
            inner.push('|');
            inner.push_str(alias);
        }
        format!("[[{inner}]]")
    }
}

impl fmt::Display for Wikilink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.render())
    }
}

/// One piece of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Prose, including the punctuation this scanner does not model.
    Text(String),
    /// A `` `code span` ``, exactly as written, delimiters included.
    ///
    /// The delimiters are kept because a span opened with two backticks is not
    /// the same text as one opened with one: rebuilding it from the content
    /// alone would change the note. [`Inline::code_content`] is the content.
    Code(String),
    /// A `[[link]]`.
    Link(Wikilink),
    /// An `![[embed]]`.
    Embed(Wikilink),
    /// A `#tag`, without the `#`.
    Tag(String),
}

impl Inline {
    /// The content of a code span, without its backtick run.
    #[must_use]
    pub fn code_content(&self) -> Option<&str> {
        match self {
            Self::Code(raw) => {
                let width = raw.chars().take_while(|c| *c == '`').count();
                raw.get(width..raw.len().saturating_sub(width))
            }
            Self::Text(_) | Self::Link(_) | Self::Embed(_) | Self::Tag(_) => None,
        }
    }
}

/// A piece of a line, with the line it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSite {
    /// The line, 1-based, counted from the start of the file.
    pub line: usize,
    /// The piece.
    pub inline: Inline,
}

impl InlineSite {
    /// The link, when this site is one.
    #[must_use]
    pub const fn link(&self) -> Option<&Wikilink> {
        match &self.inline {
            Inline::Link(link) | Inline::Embed(link) => Some(link),
            Inline::Text(_) | Inline::Code(_) | Inline::Tag(_) => None,
        }
    }
}

/// Scan one line's text for the four things that matter.
///
/// The returned pieces concatenate back to `text`, so a caller can rebuild the
/// line from them. That property is asserted in this module's tests for the
/// same reason [`super::line`] asserts it: a scanner that drops the characters
/// it does not understand would silently rewrite prose.
#[must_use]
pub fn scan(text: &str) -> Vec<Inline> {
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    let mut out: Vec<Inline> = Vec::new();
    let mut text_start = 0;
    let mut index = 0;

    while index < characters.len() {
        let (offset, character) = characters[index];

        if character == '\\' {
            // An escape consumes the next character, so `\[[x]]` is text.
            index += 2;
            continue;
        }

        if character == '`' {
            if let Some((end, width)) = closing_backticks(&characters, index) {
                push_text(&mut out, &text[text_start..offset]);
                let close = characters[end].0 + width;
                out.push(Inline::Code(text[offset..close].to_owned()));
                text_start = close;
                index = end + width;
                continue;
            }
            index += 1;
            continue;
        }

        if character == '!'
            && opens_link(&characters, index + 1)
            && let Some(end) = closing_brackets(&characters, index + 1)
        {
            push_text(&mut out, &text[text_start..offset]);
            out.push(Inline::Embed(Wikilink::parse(link_inner(
                text,
                &characters,
                index + 1,
                end,
            ))));
            text_start = characters[end].0 + 2;
            index = end + 1;
            continue;
        }

        if character == '['
            && opens_link(&characters, index)
            && let Some(end) = closing_brackets(&characters, index)
        {
            push_text(&mut out, &text[text_start..offset]);
            out.push(Inline::Link(Wikilink::parse(link_inner(
                text,
                &characters,
                index,
                end,
            ))));
            text_start = characters[end].0 + 2;
            index = end + 1;
            continue;
        }

        if character == '#' {
            let boundary = index == 0
                || characters[index - 1].1.is_whitespace()
                || matches!(characters[index - 1].1, '(' | '[' | '"' | '\'');
            if boundary {
                let mut end = index + 1;
                while end < characters.len() && is_tag_character(characters[end].1) {
                    end += 1;
                }
                let tag: String = characters[index + 1..end].iter().map(|(_, c)| *c).collect();
                if !tag.is_empty() && tag.chars().any(|c| !c.is_ascii_digit()) {
                    push_text(&mut out, &text[text_start..offset]);
                    let last = characters[end - 1];
                    text_start = last.0 + last.1.len_utf8();
                    out.push(Inline::Tag(tag));
                    index = end;
                    continue;
                }
            }
        }

        index += 1;
    }

    push_text(&mut out, &text[text_start..]);
    out
}

/// The text between the brackets of the link that opens at `open` and closes at
/// `end`.
fn link_inner<'a>(text: &'a str, characters: &[(usize, char)], open: usize, end: usize) -> &'a str {
    let start = characters[open + 1].0 + 1;
    let stop = characters[end].0;
    if start >= stop {
        return "";
    }
    &text[start..stop]
}

/// Append prose, dropping an empty run so the pieces stay meaningful.
fn push_text(out: &mut Vec<Inline>, text: &str) {
    if !text.is_empty() {
        out.push(Inline::Text(text.to_owned()));
    }
}

/// Whether `[[` starts at `index`.
const fn opens_link(characters: &[(usize, char)], index: usize) -> bool {
    index + 1 < characters.len() && characters[index].1 == '[' && characters[index + 1].1 == '['
}

/// The index of the `]]` that closes the link opening at `open`, when there is
/// one.
///
/// The returned index is the first `]`; the second is at `end + 1`.
const fn closing_brackets(characters: &[(usize, char)], open: usize) -> Option<usize> {
    let mut index = open + 2;
    while index + 1 < characters.len() {
        if characters[index].1 == ']' && characters[index + 1].1 == ']' {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// The index and width of the backtick run that closes the span opening at
/// `open`.
///
/// A run of `n` backticks is closed by a run of exactly `n`, which is how a
/// span can contain a single backtick.
const fn closing_backticks(characters: &[(usize, char)], open: usize) -> Option<(usize, usize)> {
    let mut width = 0;
    while open + width < characters.len() && characters[open + width].1 == '`' {
        width += 1;
    }
    let mut index = open + width;
    while index < characters.len() {
        if characters[index].1 == '`' {
            let mut run = 0;
            while index + run < characters.len() && characters[index + run].1 == '`' {
                run += 1;
            }
            if run == width {
                return Some((index, width));
            }
            index += run;
            continue;
        }
        index += 1;
    }
    None
}

/// Whether a character can appear in a tag.
const fn is_tag_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '/' | '-' | '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(text: &str) -> Vec<Wikilink> {
        scan(text)
            .into_iter()
            .filter_map(|inline| match inline {
                Inline::Link(link) | Inline::Embed(link) => Some(link),
                Inline::Text(_) | Inline::Code(_) | Inline::Tag(_) => None,
            })
            .collect()
    }

    /// The pieces put the line back together, in order.
    fn assert_lossless(text: &str) {
        let mut rebuilt = String::new();
        for inline in scan(text) {
            match inline {
                Inline::Text(text) => rebuilt.push_str(&text),
                Inline::Code(raw) => rebuilt.push_str(&raw),
                Inline::Link(link) => rebuilt.push_str(&link.render()),
                Inline::Embed(link) => {
                    rebuilt.push('!');
                    rebuilt.push_str(&link.render());
                }
                Inline::Tag(tag) => {
                    rebuilt.push('#');
                    rebuilt.push_str(&tag);
                }
            }
        }
        assert_eq!(rebuilt, text, "scan lost text in {text:?}");
    }

    #[test]
    fn a_plain_link_has_only_a_target() {
        let found = links("see [[Note]] please");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].target(), "Note");
        assert_eq!(found[0].heading(), None);
        assert_eq!(found[0].block(), None);
        assert_eq!(found[0].alias(), None);
    }

    #[test]
    fn an_alias_is_everything_after_the_first_pipe() {
        let found = links("[[Note|the alias]]");
        assert_eq!(found[0].target(), "Note");
        assert_eq!(found[0].alias(), Some("the alias"));
    }

    #[test]
    fn a_heading_anchor_is_read() {
        let found = links("[[Note#A Heading]]");
        assert_eq!(found[0].target(), "Note");
        assert_eq!(found[0].heading(), Some("A Heading"));
        assert_eq!(found[0].block(), None);
    }

    #[test]
    fn a_block_anchor_is_read() {
        let found = links("[[Note#^abc-1]]");
        assert_eq!(found[0].target(), "Note");
        assert_eq!(found[0].heading(), None);
        assert_eq!(found[0].block(), Some("abc-1"));
    }

    #[test]
    fn a_same_note_anchor_has_no_target() {
        let found = links("[[#Local]] and [[#^b]]");
        assert!(found[0].is_local());
        assert_eq!(found[0].heading(), Some("Local"));
        assert!(found[1].is_local());
        assert_eq!(found[1].block(), Some("b"));
    }

    #[test]
    fn the_alias_wins_over_the_anchor_separator() {
        // `[[A|b#c]]` aliases a link to A; the `#` is in the alias.
        let found = links("[[A|b#c]]");
        assert_eq!(found[0].target(), "A");
        assert_eq!(found[0].heading(), None);
        assert_eq!(found[0].alias(), Some("b#c"));

        // `[[A#b|c]]` links to a heading and displays `c`.
        let found = links("[[A#b|c]]");
        assert_eq!(found[0].target(), "A");
        assert_eq!(found[0].heading(), Some("b"));
        assert_eq!(found[0].alias(), Some("c"));
    }

    #[test]
    fn an_embed_is_not_a_link() {
        let scanned = scan("![[Image]]");
        assert_eq!(scanned.len(), 1);
        assert!(matches!(scanned[0], Inline::Embed(_)));
    }

    #[test]
    fn an_escaped_link_is_text() {
        let scanned = scan("\\[[not a link]]");
        assert!(
            scanned
                .iter()
                .all(|inline| !matches!(inline, Inline::Link(_))),
            "an escaped link must not be parsed: {scanned:?}"
        );
    }

    #[test]
    fn a_link_inside_a_code_span_is_code() {
        let scanned = scan("`[[Note]]`");
        assert_eq!(scanned, vec![Inline::Code(String::from("`[[Note]]`"))]);
        assert_eq!(scanned[0].code_content(), Some("[[Note]]"));
    }

    #[test]
    fn a_span_can_hold_a_backtick() {
        let scanned = scan("``a ` b``");
        assert_eq!(scanned, vec![Inline::Code(String::from("``a ` b``"))]);
        assert_eq!(scanned[0].code_content(), Some("a ` b"));
    }

    #[test]
    fn tags_start_at_a_word_boundary_and_are_not_all_digits() {
        assert_eq!(scan("#note"), vec![Inline::Tag(String::from("note"))]);
        assert_eq!(
            scan("#nested/tag"),
            vec![Inline::Tag(String::from("nested/tag"))]
        );
        assert_eq!(scan("#1"), vec![Inline::Text(String::from("#1"))]);
        assert_eq!(
            scan("a#b"),
            vec![Inline::Text(String::from("a#b"))],
            "a tag does not start mid-word"
        );
    }

    #[test]
    fn a_hash_inside_a_link_is_not_a_tag() {
        let scanned = scan("[[Note#Heading]]");
        assert!(
            scanned
                .iter()
                .all(|inline| !matches!(inline, Inline::Tag(_))),
            "{scanned:?}"
        );
    }

    #[test]
    fn scanning_is_lossless_for_every_shape() {
        for text in [
            "",
            "plain prose",
            "[[A]] [[B|c]] [[D#E]] [[F#^g]] [[#h]]",
            "![[embedded]] and [[linked]]",
            "`code` and ``more `code``",
            "\\[[escaped]] [[real]]",
            "#tag #nested/tag #1",
            "a ] [ ] ] b",
            "[[unclosed",
            "``unclosed",
            "!!![[x]]",
        ] {
            assert_lossless(text);
        }
    }

    #[test]
    fn an_unclosed_link_is_text() {
        assert_eq!(
            scan("[[unclosed"),
            vec![Inline::Text(String::from("[[unclosed"))]
        );
    }

    #[test]
    fn a_link_round_trips_through_its_own_render() {
        for text in ["[[A]]", "[[B|c]]", "[[D#E]]", "[[F#^g]]", "[[#h]]"] {
            let found = links(text);
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!(found[0].render(), text);
        }
    }
}
