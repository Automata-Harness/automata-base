//! The Markdown parser: a note's bytes, read and given back unchanged.
//!
//! # The two rules this module exists to keep
//!
//! **A read is a read.** Parsing takes a `&str` and touches no filesystem.
//! There is no cache, no hash, no "last seen" marker, and no status written
//! back into the note - ADR-0006 makes the note the source of truth and the
//! index disposable, and a tool that records its own opinion in a note turns
//! prose into a merge conflict. The only function in this crate that writes a
//! note's bytes is [`crate::replen_vault::Note::write_normalized`], and it is a different
//! call from the one that reads.
//!
//! **Rendering is exact.** `parse(source).render() == source`, byte for byte,
//! including frontmatter key order, comments, CRLF, trailing whitespace and a
//! missing final newline. It is achieved by slicing rather than by
//! reconstruction: every block owns the raw lines it covers and the renderer
//! concatenates them. The property is not "the parser is careful"; it is that
//! the parser has nothing to be careful *with* - it never holds a normalised
//! copy of a line.
//!
//! # What the round trip costs
//!
//! Nothing, because there is nothing to normalise on the way through. The
//! *normalised* form exists too ([`Document::render_normalized`]) and is a
//! separate, explicit call: it sorts frontmatter keys, strips trailing
//! whitespace outside fenced code, and ends the file with exactly one newline.
//! A note the tool writes goes through that one. A note the tool reads does
//! not.
//!
//! # Structure
//!
//! | Module | Reads |
//! |---|---|
//! | [`line`](mod@line) | the line splitter, and the terminators it preserves |
//! | [`frontmatter`] | the YAML subset, kept whole |
//! | [`block`] | headings, fences, callouts, prose, block ids |
//! | [`inline`] | wikilinks, embeds, tags, code spans |
//! | [`slug`] | the stable heading anchor |
//!
//! # Example
//!
//! ```
//! use replen_base::replen_vault::parse::Document;
//!
//! let source = "# A note\n\nSee [[Other|the other one]].\n";
//! let document = Document::parse(source)?;
//! assert_eq!(document.render(), source);
//! assert_eq!(document.headings().len(), 1);
//! assert_eq!(document.links().len(), 1);
//! # Ok::<(), replen_base::replen_vault::NoteDefect>(())
//! ```

pub mod block;
pub mod frontmatter;
pub mod inline;
pub mod line;
pub mod slug;

use std::fmt::Write as _;

use crate::replen_vault::error::NoteDefect;

pub use block::{Blank, Block, BlockId, Callout, Fence, Heading, Paragraph, Rule};
pub use frontmatter::{Entry, Frontmatter, Node, Value};
pub use inline::{Inline, InlineSite, Wikilink};
pub use line::Line;
pub use slug::Slugger;

/// A parsed note.
///
/// The document is read-only on purpose: there is no `set_field`, so no caller
/// can edit a note in place and then be surprised by what the renderer does
/// with it. Editing a note is a later item's job, and it will have to say
/// explicitly what it rewrites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    frontmatter: Option<Frontmatter>,
    blocks: Vec<Block>,
    ending: String,
}

impl Document {
    /// Parse a note's bytes.
    ///
    /// # Errors
    ///
    /// Returns [`NoteDefect`] when the frontmatter is not closed, when a
    /// frontmatter line is not a `key: value` pair, a list item, a comment or a
    /// blank line, when a key is declared twice, or when a block id marker has
    /// nothing after it. Each names the line and what was expected there.
    pub fn parse(source: &str) -> Result<Self, NoteDefect> {
        let lines = line::split(source);

        let (frontmatter, consumed) = match frontmatter::parse(&lines)? {
            Some((mut block, consumed)) => {
                frontmatter::classify_continuations(&mut block);
                (Some(block), consumed)
            }
            None => (None, 0),
        };

        let mut blocks = block::parse_blocks(&lines[consumed..], consumed + 1, 0)?;
        assign_slugs(&mut blocks);

        Ok(Self {
            frontmatter,
            blocks,
            ending: line::dominant_ending(&lines),
        })
    }

    /// The frontmatter, when the note has one.
    #[must_use]
    pub const fn frontmatter(&self) -> Option<&Frontmatter> {
        self.frontmatter.as_ref()
    }

    /// The body blocks, in document order.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The terminator the note mostly uses.
    #[must_use]
    pub fn ending(&self) -> &str {
        &self.ending
    }

    /// How many lines the note has.
    ///
    /// Equal to the number of lines the source split into: the blocks and the
    /// frontmatter partition it, which is the structural half of the round-trip
    /// property and is asserted in the tests.
    #[must_use]
    pub fn line_count(&self) -> usize {
        let front: usize = self.frontmatter.as_ref().map_or(0, Frontmatter::line_count);
        front + self.blocks.iter().map(Block::line_count).sum::<usize>()
    }

    /// Every heading, in document order, including the ones inside callouts.
    #[must_use]
    pub fn headings(&self) -> Vec<&Heading> {
        let mut out = Vec::new();
        collect(&self.blocks, &mut |block| {
            if let Block::Heading(heading) = block {
                out.push(heading);
            }
        });
        out
    }

    /// Every link, embed and tag, with the line it is on.
    #[must_use]
    pub fn inlines(&self) -> Vec<&InlineSite> {
        let mut out = Vec::new();
        collect(&self.blocks, &mut |block| {
            out.extend(block.inlines().iter());
        });
        out
    }

    /// Every block id the note declares, in document order.
    #[must_use]
    pub fn block_ids(&self) -> Vec<&BlockId> {
        let mut out = Vec::new();
        collect(&self.blocks, &mut |block| match block {
            Block::Heading(heading) => {
                if let Some(id) = &heading.block_id {
                    out.push(id);
                }
            }
            Block::Paragraph(paragraph) => {
                if let Some(id) = &paragraph.block_id {
                    out.push(id);
                }
            }
            Block::Blank(_) | Block::Fence(_) | Block::Callout(_) | Block::Rule(_) => {}
        });
        out
    }

    /// The frontmatter keys whose value this parser does not model.
    ///
    /// A key is here when its value is [`Value::Other`]: a nested map, a block
    /// scalar, a flow mapping. The keys are returned in declaration order.
    ///
    /// This exists because [`Document::render_normalized`] emits those entries
    /// byte for byte, so a note holding one comes back half normalised. A
    /// caller that needs a fully normalised document asks this first and
    /// refuses the note, naming the key, instead of writing a file whose two
    /// halves moved for different reasons.
    #[must_use]
    pub fn unmodelled(&self) -> Vec<&str> {
        self.frontmatter.as_ref().map_or_default(|frontmatter| {
            frontmatter
                .entries()
                .filter(|entry| entry.value() == &Value::Other)
                .map(Entry::key)
                .collect()
        })
    }

    /// Every link and embed, in document order.
    #[must_use]
    pub fn links(&self) -> Vec<&InlineSite> {
        self.inlines()
            .into_iter()
            .filter(|site| site.link().is_some())
            .collect()
    }

    /// Every inline tag, without its `#`, in document order.
    #[must_use]
    pub fn tags(&self) -> Vec<&str> {
        self.inlines()
            .into_iter()
            .filter_map(|site| match &site.inline {
                Inline::Tag(tag) => Some(tag.as_str()),
                Inline::Text(_) | Inline::Code(_) | Inline::Link(_) | Inline::Embed(_) => None,
            })
            .collect()
    }

    /// The note exactly as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Some(frontmatter) = &self.frontmatter {
            out.push_str(&frontmatter.render());
        }
        for block in &self.blocks {
            out.push_str(&block.render());
        }
        out
    }

    /// The note in the form the tool writes.
    ///
    /// Deterministic: the same document always renders to the same bytes.
    ///
    /// - frontmatter keys are sorted, and a comment line travels with the key
    ///   that follows it, so a comment is not lost and not orphaned;
    /// - each entry is written as `key: value` with one space after the colon,
    ///   and a scalar that needs quoting gets quotes;
    /// - trailing whitespace is removed from every line *except* inside fenced
    ///   code, where it is part of the code;
    /// - the file ends with exactly one terminator, and trailing blank lines
    ///   are dropped.
    ///
    /// # The limit: a value the parser does not model is emitted verbatim
    ///
    /// This is a documented limit, not a silent one, and it is the one thing a
    /// caller has to know before relying on this output.
    ///
    /// The parser models a scalar, an inline list, a block list and an empty
    /// value. Anything else - a nested map, a block scalar written with `|` or
    /// `>`, a flow mapping - is [`Value::Other`]: legal YAML, legal Obsidian,
    /// and common in the notes real users write. Those entries are **emitted
    /// byte for byte**, key order and all, because the alternative is refusing
    /// to normalise the notes that most need it.
    ///
    /// So a note containing a `Value::Other` comes back **half normalised**: the
    /// keys this parser models are sorted and stripped, and the ones it does not
    /// are untouched. That is worse than a note left alone, because the reader
    /// cannot tell which half moved. A caller that needs a fully normalised
    /// document must therefore reject the shapes this parser does not model
    /// first - [`Document::unmodelled`] names them - rather than write the
    /// result and hope.
    ///
    /// `render` has no such limit: it is exact for every note, which is why it
    /// is the function a read path uses.
    #[must_use]
    pub fn render_normalized(&self) -> String {
        let ending = self.ending.clone();
        let mut out = String::new();
        if let Some(frontmatter) = &self.frontmatter {
            out.push_str(&normalized_frontmatter(frontmatter, &ending));
        }
        for block in &self.blocks {
            out.push_str(&block.render_normalized(&ending));
        }

        while out.ends_with(&format!("{ending}{ending}")) {
            out.truncate(out.len() - ending.len());
        }
        if !out.is_empty() && !out.ends_with(&ending) {
            out.push_str(&ending);
        }
        out
    }
}

/// Walk every block, descending into callouts, in document order.
fn collect<'a>(blocks: &'a [Block], visit: &mut impl FnMut(&'a Block)) {
    for block in blocks {
        visit(block);
        if let Block::Callout(callout) = block {
            collect(&callout.children, visit);
        }
    }
}

/// Give every heading its anchor, in document order.
///
/// The slugger counts a text's occurrences as it walks, so an anchor is a
/// function of the heading's text and of how many headings with that same text
/// came before it. See [`slug`](crate::replen_vault::parse::slug) for what that costs: an
/// earlier duplicate renumbers a later one, and only a block id is stable.
fn assign_slugs(blocks: &mut [Block]) {
    fn walk(blocks: &mut [Block], slugger: &mut Slugger) {
        for block in blocks {
            match block {
                Block::Heading(heading) => heading.slug = slugger.unique(&heading.text),
                Block::Callout(callout) => walk(&mut callout.children, slugger),
                Block::Blank(_) | Block::Fence(_) | Block::Paragraph(_) | Block::Rule(_) => {}
            }
        }
    }
    let mut slugger = Slugger::new();
    walk(blocks, &mut slugger);
}

/// The frontmatter in its normalised form.
fn normalized_frontmatter(frontmatter: &Frontmatter, ending: &str) -> String {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut pending: Vec<String> = Vec::new();

    for node in frontmatter.nodes() {
        match node {
            Node::Comment(line) => pending.push(format!("{}{ending}", line.text().trim_end())),
            Node::Blank(_) => {}
            Node::Entry(entry) => {
                let mut lines = std::mem::take(&mut pending);
                lines.push(format!("{}{ending}", normalized_entry(entry, ending)));
                groups.push((entry.key().to_owned(), lines));
            }
        }
    }
    groups.sort_by(|left, right| left.0.cmp(&right.0));

    let mut out = format!("---{ending}");
    for (_, lines) in &groups {
        for line in lines {
            out.push_str(line);
        }
    }
    for line in pending {
        out.push_str(&line);
    }
    let _ = write!(out, "---{ending}");
    out
}

/// One entry in its normalised form, without its terminator.
fn normalized_entry(entry: &Entry, ending: &str) -> String {
    match entry.value() {
        Value::Empty => format!("{}:", entry.key()),
        Value::Scalar(text) => format!("{}: {}", entry.key(), quote(text)),
        Value::Inline(items) => {
            let quoted: Vec<String> = items.iter().map(|item| quote(item)).collect();
            format!("{}: [{}]", entry.key(), quoted.join(", "))
        }
        Value::Block(items) => {
            let mut out = format!("{}:", entry.key());
            for item in items {
                let _ = write!(out, "{ending}  - {}", quote(item));
            }
            out
        }
        Value::Other => {
            let mut out = format!("{}:{}", entry.key_raw(), entry.value_raw().trim_end());
            for line in entry.continuation() {
                out.push_str(ending);
                out.push_str(line.text().trim_end());
            }
            out
        }
    }
}

/// A scalar, quoted when leaving it bare would change its meaning.
fn quote(text: &str) -> String {
    let needs_quotes = text.is_empty()
        || text.starts_with(' ')
        || text.ends_with(' ')
        || text.contains('#')
        || text.contains(':')
        || text.contains('"')
        || text.contains('\'');
    if !needs_quotes {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        if character == '"' || character == '\\' {
            out.push('\\');
        }
        out.push(character);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(source: &str) -> Result<Document, NoteDefect> {
        Document::parse(source)
    }

    #[test]
    fn a_document_partitions_its_lines_and_renders_them_back() -> Result<(), NoteDefect> {
        let source = "---\ntitle: A\n---\n# Heading\n\nprose\n";
        let parsed = document(source)?;
        assert_eq!(parsed.line_count(), 6);
        assert_eq!(parsed.render(), source);
        Ok(())
    }

    #[test]
    fn headings_get_unique_slugs_in_document_order() -> Result<(), NoteDefect> {
        let parsed = document("# Notes\n\n## Notes\n\n> [!note] T\n> ### Deep\n")?;
        let slugs: Vec<&str> = parsed.headings().iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(slugs, vec!["notes", "notes-1", "deep"]);
        Ok(())
    }

    #[test]
    fn links_and_tags_are_collected_with_their_lines() -> Result<(), NoteDefect> {
        let parsed = document("one [[A]] #tag\n\n> [!note] T\n> two [[B]]\n")?;
        let targets: Vec<&str> = parsed
            .links()
            .iter()
            .filter_map(|site| site.link())
            .map(Wikilink::target)
            .collect();
        assert_eq!(targets, vec!["A", "B"]);
        assert_eq!(parsed.tags(), vec!["tag"]);
        let lines: Vec<usize> = parsed.links().iter().map(|site| site.line).collect();
        assert_eq!(lines, vec![1, 4]);
        Ok(())
    }

    #[test]
    fn normalising_sorts_keys_and_keeps_comments_with_their_key() -> Result<(), NoteDefect> {
        let parsed = document("---\nzeta: 1\n# about alpha\nalpha: 2\n---\nbody\n")?;
        assert_eq!(
            parsed.render_normalized(),
            "---\n# about alpha\nalpha: 2\nzeta: 1\n---\nbody\n"
        );
        Ok(())
    }

    #[test]
    fn normalising_ends_the_file_with_exactly_one_newline() -> Result<(), NoteDefect> {
        let parsed = document("body\n\n\n")?;
        assert_eq!(parsed.render_normalized(), "body\n");
        Ok(())
    }

    #[test]
    fn normalising_a_crlf_note_keeps_crlf() -> Result<(), NoteDefect> {
        let parsed = document("---\r\ntitle: A\r\n---\r\nbody  \r\n")?;
        assert_eq!(
            parsed.render_normalized(),
            "---\r\ntitle: A\r\n---\r\nbody\r\n"
        );
        Ok(())
    }

    #[test]
    fn a_scalar_that_needs_quoting_gets_it() -> Result<(), NoteDefect> {
        let parsed = document("---\ntitle: \"A: note\"\n---\n")?;
        assert_eq!(parsed.render_normalized(), "---\ntitle: \"A: note\"\n---\n");
        Ok(())
    }

    #[test]
    fn a_block_list_normalises_to_one_item_per_line() -> Result<(), NoteDefect> {
        let parsed = document("---\ntags:\n    - one\n    - two\n---\n")?;
        assert_eq!(
            parsed.render_normalized(),
            "---\ntags:\n  - one\n  - two\n---\n"
        );
        Ok(())
    }

    #[test]
    fn an_empty_note_is_empty() -> Result<(), NoteDefect> {
        let parsed = document("")?;
        assert_eq!(parsed.render(), "");
        assert_eq!(parsed.render_normalized(), "");
        assert_eq!(parsed.line_count(), 0);
        Ok(())
    }

    #[test]
    fn a_value_the_parser_does_not_model_is_named_and_emitted_verbatim() -> Result<(), NoteDefect> {
        let source = "---\ntitle: A\nowner:\n  name: fluffy\n  role: owner\nzeta: 1\n---\n";
        let parsed = document(source)?;

        // The limit, stated: the key is reported, and normalising leaves its
        // value exactly as written while sorting the keys around it.
        assert_eq!(parsed.unmodelled(), vec!["owner"]);
        assert_eq!(
            parsed.render_normalized(),
            "---\nowner:\n  name: fluffy\n  role: owner\ntitle: A\nzeta: 1\n---\n"
        );

        // And a note with no such value reports none, so a caller can tell the
        // two apart before it writes.
        let plain = document("---\ntitle: A\ntags: [x]\n---\n")?;
        assert_eq!(plain.unmodelled().len(), 0);

        Ok(())
    }

    #[test]
    fn a_document_without_frontmatter_has_no_unmodelled_keys() -> Result<(), NoteDefect> {
        assert_eq!(document("# A\n")?.unmodelled().len(), 0);
        Ok(())
    }
}
