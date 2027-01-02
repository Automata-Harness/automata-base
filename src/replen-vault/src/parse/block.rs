//! The block structure of a note: headings, fences, callouts, prose.
//!
//! # The one rule that makes the round trip exact
//!
//! A block owns the raw lines it covers, and the renderer concatenates them.
//! The parser's job is therefore **partition**, not reconstruction: it decides
//! which lines belong to which block, and nothing else. A parser that
//! re-emitted `format!("## {text}")` would normalise every heading the moment
//! the note was touched, and the user's diff would show their file rewritten
//! (ADR-0006: the note is the source of truth).
//!
//! The heading is the one exception, and it is deliberate: its parts are kept
//! separately - the `##` prefix, the text, the terminator - because the text is
//! what the slug is computed from, and a heading is one line, so rebuilding it
//! from three parts cannot lose a byte the way a multi-line block could. Every
//! other block keeps whole lines.
//!
//! # Nesting is a depth, not a copy
//!
//! A callout's content is the same lines with one `>` marker consumed. Rather
//! than build stripped copies of those lines - which would have to be
//! re-prefixed on render, and would then round-trip through a guess - the
//! parser carries a **depth**: a line's content at depth `n` is its text with
//! `n` quote markers removed, and the raw line is untouched. A heading inside a
//! callout is then found at depth 1 while its raw line still reads
//! `> ## Details`, so the renderer needs no rule for nesting at all.
//!
//! # What is recognised
//!
//! Headings (`#` to `######`, with a stable slug and an optional `^block-id`),
//! fenced code blocks (backtick and `~~~` fences, with an info string and a
//! language), callouts (`> [!note]`, `> [!warning]-`, nested), block ids on the
//! last line of a paragraph or alone on theirs, thematic breaks, and prose.
//! Everything else - lists, tables, emphasis - is prose: it renders exactly and
//! says nothing structural, which is the honest position until an item needs
//! more.

use super::inline::{self, InlineSite};
use super::line::Line;
use crate::replen_vault::error::NoteDefect;

/// A block of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// One or more blank lines.
    Blank(Blank),
    /// A heading.
    Heading(Heading),
    /// A fenced code block.
    Fence(Fence),
    /// A callout, with its content parsed at one quote level deeper.
    Callout(Callout),
    /// Prose: a run of lines that is none of the above.
    Paragraph(Paragraph),
    /// A thematic break.
    Rule(Rule),
}

impl Block {
    /// The block as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Blank(block) => join(&block.lines),
            Self::Heading(block) => block.render(),
            Self::Fence(block) => block.render(),
            Self::Callout(block) => block.render(),
            Self::Paragraph(block) => join(&block.lines),
            Self::Rule(block) => join(&block.lines),
        }
    }

    /// The block with its trailing whitespace removed and its terminators
    /// normalised to `ending`.
    ///
    /// Fenced code is exempt: trailing whitespace inside a fence is part of the
    /// code, and a normaliser that strips it changes what the note says.
    #[must_use]
    pub fn render_normalized(&self, ending: &str) -> String {
        match self {
            Self::Blank(block) => normalize(&block.lines, ending),
            Self::Heading(block) => block.render_normalized(ending),
            Self::Fence(block) => block.render_normalized(ending),
            Self::Callout(block) => block.render_normalized(ending),
            Self::Paragraph(block) => normalize(&block.lines, ending),
            Self::Rule(block) => normalize(&block.lines, ending),
        }
    }

    /// How many lines the block covers.
    #[must_use]
    pub fn line_count(&self) -> usize {
        match self {
            Self::Blank(block) => block.lines.len(),
            Self::Heading(_) => 1,
            Self::Fence(block) => block.line_count(),
            Self::Callout(block) => 1 + block.body.len(),
            Self::Paragraph(block) => block.lines.len(),
            Self::Rule(block) => block.lines.len(),
        }
    }

    /// The 1-based line the block starts on.
    #[must_use]
    pub const fn line(&self) -> usize {
        match self {
            Self::Blank(block) => block.line,
            Self::Heading(block) => block.line,
            Self::Fence(block) => block.line,
            Self::Callout(block) => block.line,
            Self::Paragraph(block) => block.line,
            Self::Rule(block) => block.line,
        }
    }

    /// The links, embeds and tags the block holds, at the top level of the
    /// block. A callout's own content is in its children.
    #[must_use]
    pub fn inlines(&self) -> &[InlineSite] {
        match self {
            Self::Heading(block) => &block.inlines,
            Self::Paragraph(block) => &block.inlines,
            Self::Blank(_) | Self::Fence(_) | Self::Callout(_) | Self::Rule(_) => &[],
        }
    }

    /// The block's heading, when it is one.
    #[must_use]
    pub const fn heading(&self) -> Option<&Heading> {
        match self {
            Self::Heading(block) => Some(block),
            Self::Blank(_)
            | Self::Fence(_)
            | Self::Callout(_)
            | Self::Paragraph(_)
            | Self::Rule(_) => None,
        }
    }

    /// The block's callout, when it is one.
    #[must_use]
    pub const fn callout(&self) -> Option<&Callout> {
        match self {
            Self::Callout(block) => Some(block),
            Self::Blank(_)
            | Self::Heading(_)
            | Self::Fence(_)
            | Self::Paragraph(_)
            | Self::Rule(_) => None,
        }
    }

    /// The block's fence, when it is one.
    #[must_use]
    pub const fn fence(&self) -> Option<&Fence> {
        match self {
            Self::Fence(block) => Some(block),
            Self::Blank(_)
            | Self::Heading(_)
            | Self::Callout(_)
            | Self::Paragraph(_)
            | Self::Rule(_) => None,
        }
    }
}

/// Blank lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blank {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The lines.
    pub lines: Vec<Line>,
}

/// A heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The indentation, the `#` run and the space after it, exactly.
    pub prefix: String,
    /// The heading's text and its terminator, exactly as written.
    pub text_raw: String,
    /// The terminator.
    pub ending: String,
    /// How many `#` the heading has.
    pub level: u8,
    /// The text, trimmed and without a trailing block id.
    pub text: String,
    /// The anchor the heading answers to.
    pub slug: String,
    /// The block id on the heading, when it has one.
    pub block_id: Option<BlockId>,
    /// The links and tags in the heading's text.
    pub inlines: Vec<InlineSite>,
}

impl Heading {
    /// The heading as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        format!("{}{}{}", self.prefix, self.text_raw, self.ending)
    }

    /// The heading with its trailing whitespace removed.
    #[must_use]
    pub fn render_normalized(&self, ending: &str) -> String {
        format!("{}{}{}", self.prefix, self.text_raw.trim_end(), ending)
    }
}

/// A fenced code block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fence {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The opening fence line, exactly.
    pub open: Line,
    /// The info string, trimmed, when the opening line had one.
    pub info: Option<String>,
    /// The first word of the info string, when there is one.
    pub language: Option<String>,
    /// The lines between the fences, exactly. Code is never normalised.
    pub content: Vec<Line>,
    /// The closing fence line, when the fence is closed.
    pub close: Option<Line>,
}

impl Fence {
    /// How many lines the fence covers.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.content.len() + 1 + usize::from(self.close.is_some())
    }

    /// Whether the note closes the fence.
    ///
    /// An unclosed fence is not an error: it is valid Markdown and it runs to
    /// the end of the note, so refusing it would refuse a note a human can
    /// read.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.close.is_some()
    }

    /// The fence as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(self.open.raw());
        out.push_str(&join(&self.content));
        if let Some(close) = &self.close {
            out.push_str(close.raw());
        }
        out
    }

    /// The fence with its fence lines normalised and its code untouched.
    #[must_use]
    pub fn render_normalized(&self, ending: &str) -> String {
        let mut out = String::new();
        out.push_str(self.open.text().trim_end());
        out.push_str(ending);
        out.push_str(&join(&self.content));
        if let Some(close) = &self.close {
            out.push_str(close.text().trim_end());
            out.push_str(ending);
        }
        out
    }
}

/// A callout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callout {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The `> [!type]` line, exactly.
    pub marker: Line,
    /// The type, lowercased: `note`, `warning`, `tip`, or anything else the
    /// author wrote.
    pub kind: String,
    /// The title after the type, empty when the author gave none.
    pub title: String,
    /// `+` or `-` when the author declared the callout folded open or closed.
    pub fold: Option<char>,
    /// The lines after the marker, exactly.
    pub body: Vec<Line>,
    /// The body, parsed one quote level deeper.
    pub children: Vec<Block>,
}

impl Callout {
    /// The callout as it was read.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = self.marker.raw().to_owned();
        out.push_str(&join(&self.body));
        out
    }

    /// The callout with its lines normalised.
    #[must_use]
    pub fn render_normalized(&self, ending: &str) -> String {
        let mut out = self.marker.text().trim_end().to_owned();
        out.push_str(ending);
        for child in &self.children {
            out.push_str(&child.render_normalized(ending));
        }
        out
    }
}

/// A run of prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paragraph {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The lines.
    pub lines: Vec<Line>,
    /// The block id on the paragraph's last line, when it has one.
    pub block_id: Option<BlockId>,
    /// The links and tags in the paragraph.
    pub inlines: Vec<InlineSite>,
}

/// A thematic break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The block's first line, 1-based.
    pub line: usize,
    /// The lines.
    pub lines: Vec<Line>,
}

/// A block id: `^name` at the end of a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockId {
    /// The id, without the `^`.
    pub id: String,
    /// The line it is on, 1-based.
    pub line: usize,
}

/// Parse `lines` at `depth`, whose first line is line `first` of the note.
///
/// Every line is placed in exactly one block, so the blocks concatenate back to
/// the lines they came from.
pub(super) fn parse_blocks(
    lines: &[Line],
    first: usize,
    depth: usize,
) -> Result<Vec<Block>, NoteDefect> {
    let mut blocks = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let number = first + index;
        let text = content(&lines[index], depth);

        if text.trim().is_empty() {
            let start = index;
            while index < lines.len() && content(&lines[index], depth).trim().is_empty() {
                index += 1;
            }
            blocks.push(Block::Blank(Blank {
                line: number,
                lines: lines[start..index].to_vec(),
            }));
            continue;
        }

        if let Some(heading) = heading_of(text, number, &lines[index])? {
            blocks.push(Block::Heading(heading));
            index += 1;
            continue;
        }

        if let Some(open) = fence_open(text) {
            let (fence, consumed) = fence_at(lines, index, depth, number, open);
            blocks.push(Block::Fence(fence));
            index += consumed;
            continue;
        }

        if quote_depth(&lines[index]) > depth
            && let Some((kind, title, fold)) = callout_marker(content(&lines[index], depth + 1))
        {
            let start = index;
            while index < lines.len() && quote_depth(&lines[index]) > depth {
                index += 1;
            }
            let body = lines[start + 1..index].to_vec();
            let children = parse_blocks(&lines[start + 1..index], number + 1, depth + 1)?;
            blocks.push(Block::Callout(Callout {
                line: number,
                marker: lines[start].clone(),
                kind,
                title,
                fold,
                body,
                children,
            }));
            continue;
        }

        if is_rule(text) {
            blocks.push(Block::Rule(Rule {
                line: number,
                lines: vec![lines[index].clone()],
            }));
            index += 1;
            continue;
        }

        let start = index;
        while index < lines.len() {
            let text = content(&lines[index], depth);
            if text.trim().is_empty()
                || heading_of(text, first + index, &lines[index])?.is_some()
                || fence_open(text).is_some()
                || is_rule(text)
                || (quote_depth(&lines[index]) > depth
                    && callout_marker(content(&lines[index], depth + 1)).is_some())
            {
                break;
            }
            index += 1;
        }

        let slice = &lines[start..index];
        if slice.is_empty() {
            // Defensive: every branch above either consumes the line or falls
            // through to here, so this cannot happen - but an empty paragraph
            // would loop forever, and a parser that hangs is worse than one
            // that includes a line it does not understand.
            index += 1;
            continue;
        }
        let mut inlines = Vec::new();
        for (offset, line) in slice.iter().enumerate() {
            let text = content(line, depth);
            for inline in inline::scan(text) {
                inlines.push(InlineSite {
                    line: number + offset,
                    inline,
                });
            }
        }
        let block_id = trailing_block_id(slice, depth, number)?;

        blocks.push(Block::Paragraph(Paragraph {
            line: number,
            lines: slice.to_vec(),
            block_id,
            inlines,
        }));
    }

    Ok(blocks)
}

/// A line's content at `depth` quote levels.
fn content(line: &Line, depth: usize) -> &str {
    let mut rest = line.text();
    for _ in 0..depth {
        let Some(after) = rest.strip_prefix('>') else {
            return "";
        };
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    rest
}

/// How many quote markers a line starts with.
fn quote_depth(line: &Line) -> usize {
    let mut rest = line.text();
    let mut depth = 0;
    while let Some(after) = rest.strip_prefix('>') {
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    depth
}

/// A heading, when the line is one.
fn heading_of(text: &str, number: usize, line: &Line) -> Result<Option<Heading>, NoteDefect> {
    let bytes = text.as_bytes();
    let mut indent = 0;
    while indent < bytes.len() && indent < 3 && bytes[indent] == b' ' {
        indent += 1;
    }
    if indent == 3 && bytes.get(3) == Some(&b' ') {
        return Ok(None);
    }
    let mut hashes = 0;
    while indent + hashes < bytes.len() && bytes[indent + hashes] == b'#' {
        hashes += 1;
    }
    if hashes == 0 || hashes > 6 {
        return Ok(None);
    }
    let after = indent + hashes;
    if after < bytes.len() && bytes[after] != b' ' {
        return Ok(None);
    }
    let prefix_len = if after < bytes.len() {
        after + 1
    } else {
        after
    };

    let prefix = text[..prefix_len].to_owned();
    let text_raw = text[prefix_len..].to_owned();
    let (block_id, body) = split_block_id(&text_raw, number)?;
    let title = body.trim().to_owned();

    let mut inlines = Vec::new();
    for inline in inline::scan(&title) {
        inlines.push(InlineSite {
            line: number,
            inline,
        });
    }

    Ok(Some(Heading {
        line: number,
        prefix,
        ending: line.ending().to_owned(),
        text_raw,
        level: u8::try_from(hashes).unwrap_or(6),
        slug: String::new(),
        text: title,
        block_id,
        inlines,
    }))
}

/// A fence's opening, when the line opens one.
struct FenceOpen {
    marker: u8,
    width: usize,
    info: Option<String>,
}

/// The fence a line opens, when it opens one.
fn fence_open(text: &str) -> Option<FenceOpen> {
    let bytes = text.as_bytes();
    let mut indent = 0;
    while indent < bytes.len() && indent < 3 && bytes[indent] == b' ' {
        indent += 1;
    }
    let marker = *bytes.get(indent)?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let mut width = 0;
    while indent + width < bytes.len() && bytes[indent + width] == marker {
        width += 1;
    }
    if width < 3 {
        return None;
    }
    let info = text[indent + width..].trim();
    if marker == b'`' && info.contains('`') {
        return None;
    }
    Some(FenceOpen {
        marker,
        width,
        info: if info.is_empty() {
            None
        } else {
            Some(info.to_owned())
        },
    })
}

/// Collect a fence from `index`.
fn fence_at(
    lines: &[Line],
    index: usize,
    depth: usize,
    number: usize,
    open: FenceOpen,
) -> (Fence, usize) {
    let mut body = Vec::new();
    let mut close = None;
    let mut cursor = index + 1;

    while cursor < lines.len() {
        if is_fence_close(content(&lines[cursor], depth), open.marker, open.width) {
            close = Some(lines[cursor].clone());
            cursor += 1;
            break;
        }
        body.push(lines[cursor].clone());
        cursor += 1;
    }

    let language = open
        .info
        .as_deref()
        .and_then(|info| info.split_whitespace().next())
        .map(str::to_owned);

    (
        Fence {
            line: number,
            open: lines[index].clone(),
            info: open.info,
            language,
            content: body,
            close,
        },
        cursor - index,
    )
}

/// Whether a line closes a fence.
fn is_fence_close(text: &str, marker: u8, width: usize) -> bool {
    let trimmed = text.trim_start();
    let bytes = trimmed.as_bytes();
    let mut run = 0;
    while run < bytes.len() && bytes[run] == marker {
        run += 1;
    }
    run >= width && trimmed[run..].trim().is_empty()
}

/// The callout a marker line declares.
fn callout_marker(content: &str) -> Option<(String, String, Option<char>)> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix("[!")?;
    let close = rest.find(']')?;
    let mut kind = rest[..close].trim().to_owned();
    let mut fold = None;
    if let Some(last) = kind.chars().last()
        && (last == '+' || last == '-')
    {
        fold = Some(last);
        kind.pop();
    }
    let after = &rest[close + 1..];
    if fold.is_none()
        && let Some(first) = after.chars().next()
        && (first == '+' || first == '-')
    {
        fold = Some(first);
    }
    let title = match fold {
        Some(character) if after.starts_with(character) => after[character.len_utf8()..].trim(),
        _ => after.trim(),
    };
    if kind.is_empty() {
        return None;
    }
    Some((kind.to_lowercase(), title.to_owned(), fold))
}

/// Whether a line is a thematic break.
fn is_rule(text: &str) -> bool {
    let trimmed = text.trim();
    let mut character = None;
    let mut count = 0;
    for candidate in trimmed.chars() {
        if candidate == ' ' || candidate == '\t' {
            continue;
        }
        match character {
            None if matches!(candidate, '-' | '*' | '_') => {
                character = Some(candidate);
                count = 1;
            }
            Some(known) if candidate == known => count += 1,
            _ => return false,
        }
    }
    count >= 3
}

/// Split a trailing ` ^id` off a heading's text.
fn split_block_id(text: &str, number: usize) -> Result<(Option<BlockId>, String), NoteDefect> {
    let trimmed = text.trim_end();
    let Some(caret) = trimmed.rfind('^') else {
        return Ok((None, text.to_owned()));
    };
    let before = &trimmed[..caret];
    if !before.is_empty() && !before.ends_with(char::is_whitespace) {
        return Ok((None, text.to_owned()));
    }
    let id = &trimmed[caret + 1..];
    if id.is_empty() {
        return Err(NoteDefect::EmptyBlockId { line: number });
    }
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Ok((None, text.to_owned()));
    }
    Ok((
        Some(BlockId {
            id: id.to_owned(),
            line: number,
        }),
        before.trim_end().to_owned(),
    ))
}

/// The block id a paragraph declares, when it declares one.
fn trailing_block_id(
    lines: &[Line],
    depth: usize,
    first: usize,
) -> Result<Option<BlockId>, NoteDefect> {
    let Some(last) = lines.last() else {
        return Ok(None);
    };
    let number = first + lines.len() - 1;
    let text = content(last, depth);
    let trimmed = text.trim();
    if trimmed == "^" {
        return Err(NoteDefect::EmptyBlockId { line: number });
    }
    if !trimmed.contains('^') {
        return Ok(None);
    }
    let (id, _) = split_block_id(text, number)?;
    Ok(id)
}

/// A block's lines, exactly.
fn join(lines: &[Line]) -> String {
    super::line::join(lines)
}

/// A block's lines with trailing whitespace removed and terminators
/// normalised.
fn normalize(lines: &[Line], ending: &str) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(line.text().trim_end());
        out.push_str(ending);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_vault::parse::line::split;

    fn blocks(text: &str) -> Result<Vec<Block>, NoteDefect> {
        let lines = split(text);
        parse_blocks(&lines, 1, 0)
    }

    fn rendered(text: &str) -> Result<String, NoteDefect> {
        let mut out = String::new();
        for block in blocks(text)? {
            out.push_str(&block.render());
        }
        Ok(out)
    }

    #[test]
    fn the_blocks_partition_the_lines() -> Result<(), NoteDefect> {
        let text =
            "# A\n\nprose one\nprose two\n\n> [!note] T\n> body\n\n```rust\ncode\n```\n\n---\n";
        let lines = split(text);
        let blocks = parse_blocks(&lines, 1, 0)?;
        let total: usize = blocks.iter().map(Block::line_count).sum();
        assert_eq!(total, lines.len());
        assert_eq!(rendered(text)?, text);
        Ok(())
    }

    #[test]
    fn a_heading_keeps_its_prefix_and_its_trailing_space() -> Result<(), NoteDefect> {
        let parsed = blocks("## A heading  \n")?;
        let Block::Heading(heading) = &parsed[0] else {
            panic!("expected a heading, found {parsed:?}");
        };
        assert_eq!(heading.level, 2);
        assert_eq!(heading.prefix, "## ");
        assert_eq!(heading.text_raw, "A heading  ");
        assert_eq!(heading.text, "A heading");
        assert_eq!(heading.render(), "## A heading  \n");
        Ok(())
    }

    #[test]
    fn a_hash_without_a_space_is_not_a_heading() -> Result<(), NoteDefect> {
        let parsed = blocks("#tag at the start of a line\n")?;
        assert!(parsed[0].heading().is_none(), "{parsed:?}");
        Ok(())
    }

    #[test]
    fn seven_hashes_are_not_a_heading() -> Result<(), NoteDefect> {
        let parsed = blocks("####### too many\n")?;
        assert!(parsed[0].heading().is_none(), "{parsed:?}");
        Ok(())
    }

    #[test]
    fn a_fence_keeps_its_info_and_its_language() -> Result<(), NoteDefect> {
        let parsed = blocks("```rust,no_run\nfn main() {}\n```\n")?;
        let fence = parsed[0]
            .fence()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        assert_eq!(fence.info.as_deref(), Some("rust,no_run"));
        assert_eq!(fence.language.as_deref(), Some("rust,no_run"));
        assert!(fence.is_closed());
        assert_eq!(fence.render(), "```rust,no_run\nfn main() {}\n```\n");
        Ok(())
    }

    #[test]
    fn a_tilde_fence_is_a_fence() -> Result<(), NoteDefect> {
        let parsed = blocks("~~~python\nprint(1)\n~~~\n")?;
        let fence = parsed[0]
            .fence()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        assert_eq!(fence.language.as_deref(), Some("python"));
        Ok(())
    }

    #[test]
    fn an_unclosed_fence_runs_to_the_end() -> Result<(), NoteDefect> {
        let text = "```\ncode\nmore\n";
        let parsed = blocks(text)?;
        let fence = parsed[0]
            .fence()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        assert!(!fence.is_closed());
        assert_eq!(fence.content.len(), 2);
        assert_eq!(rendered(text)?, text);
        Ok(())
    }

    #[test]
    fn a_callout_carries_its_kind_title_and_fold() -> Result<(), NoteDefect> {
        let parsed = blocks("> [!warning]- Mind the gap\n> body\n")?;
        let callout = parsed[0]
            .callout()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        assert_eq!(callout.kind, "warning");
        assert_eq!(callout.title, "Mind the gap");
        assert_eq!(callout.fold, Some('-'));
        assert_eq!(callout.children.len(), 1);
        Ok(())
    }

    #[test]
    fn a_nested_callout_is_parsed_at_the_deeper_level() -> Result<(), NoteDefect> {
        let text = "> [!note] Outer\n> > [!tip] Inner\n> > nested body\n";
        let parsed = blocks(text)?;
        let outer = parsed[0]
            .callout()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        let inner = outer.children[0]
            .callout()
            .ok_or(NoteDefect::EmptyBlockId { line: 2 })?;
        assert_eq!(inner.kind, "tip");
        assert_eq!(inner.title, "Inner");
        assert_eq!(rendered(text)?, text);
        Ok(())
    }

    #[test]
    fn a_heading_inside_a_callout_is_found_at_depth_one() -> Result<(), NoteDefect> {
        let parsed = blocks("> [!note] T\n> ## Inside\n")?;
        let callout = parsed[0]
            .callout()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        let heading = callout.children[0]
            .heading()
            .ok_or(NoteDefect::EmptyBlockId { line: 2 })?;
        assert_eq!(heading.text, "Inside");
        Ok(())
    }

    #[test]
    fn a_fence_inside_a_callout_stays_inside_it() -> Result<(), NoteDefect> {
        let text = "> [!note] T\n> ```rust\n> code\n> ```\n";
        let parsed = blocks(text)?;
        let callout = parsed[0]
            .callout()
            .ok_or(NoteDefect::EmptyBlockId { line: 1 })?;
        let fence = callout.children[0]
            .fence()
            .ok_or(NoteDefect::EmptyBlockId { line: 2 })?;
        assert_eq!(fence.language.as_deref(), Some("rust"));
        assert_eq!(fence.content.len(), 1);
        assert_eq!(rendered(text)?, text);
        Ok(())
    }

    #[test]
    fn a_block_id_on_a_paragraph_is_read() -> Result<(), NoteDefect> {
        let parsed = blocks("Some prose ^abc-1\n")?;
        let Block::Paragraph(paragraph) = &parsed[0] else {
            panic!("expected a paragraph, found {parsed:?}");
        };
        assert_eq!(
            paragraph.block_id.as_ref().map(|id| id.id.as_str()),
            Some("abc-1")
        );
        Ok(())
    }

    #[test]
    fn a_block_id_alone_on_its_line_is_read() -> Result<(), NoteDefect> {
        let parsed = blocks("^solo\n")?;
        let Block::Paragraph(paragraph) = &parsed[0] else {
            panic!("expected a paragraph, found {parsed:?}");
        };
        assert_eq!(
            paragraph.block_id.as_ref().map(|id| id.id.as_str()),
            Some("solo")
        );
        Ok(())
    }

    #[test]
    fn an_empty_block_id_is_refused() -> Result<(), NoteDefect> {
        let lines = split("Some prose ^\n");
        let error = parse_blocks(&lines, 1, 0);
        assert!(
            matches!(error, Err(NoteDefect::EmptyBlockId { line: 1 })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_thematic_break_is_not_a_paragraph() -> Result<(), NoteDefect> {
        let parsed = blocks("---\n")?;
        assert!(matches!(parsed[0], Block::Rule(_)), "{parsed:?}");
        Ok(())
    }

    #[test]
    fn three_dashes_inside_prose_are_not_a_break() -> Result<(), NoteDefect> {
        let parsed = blocks("a --- b\n")?;
        assert!(matches!(parsed[0], Block::Paragraph(_)), "{parsed:?}");
        Ok(())
    }

    #[test]
    fn normalising_strips_prose_whitespace_but_not_code() -> Result<(), NoteDefect> {
        let text = "# A  \n\nprose   \n\n```\ncode   \n```\n";
        let parsed = blocks(text)?;
        let mut normalized = String::new();
        for block in &parsed {
            normalized.push_str(&block.render_normalized("\n"));
        }
        assert_eq!(normalized, "# A\n\nprose\n\n```\ncode   \n```\n");
        Ok(())
    }

    #[test]
    fn normalising_keeps_the_line_count() -> Result<(), NoteDefect> {
        let text = "> [!note] T  \n> body  \n\nprose  \n";
        let parsed = blocks(text)?;
        let mut normalized = String::new();
        for block in &parsed {
            normalized.push_str(&block.render_normalized("\n"));
        }
        assert_eq!(normalized.lines().count(), text.lines().count());
        Ok(())
    }
}
