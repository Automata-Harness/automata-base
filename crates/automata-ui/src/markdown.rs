//! CommonMark/GFM display model carrying source byte ranges.
//!
//! Parsing happens once with pulldown-cmark; renderers consume blocks and
//! inline spans with byte ranges into the original Markdown source. Raw HTML is
//! kept as literal text, never emitted as terminal markup.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// A parsed Markdown document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownDocument {
    pub blocks: Vec<MarkdownBlock>,
}

/// One block node with its source byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownBlock {
    pub kind: MarkdownBlockKind,
    pub range: Range<usize>,
}

/// Block kinds produced from CommonMark/GFM events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlockKind {
    Paragraph(Vec<InlineSpan>),
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    Rule,
    BlockQuote(Vec<MarkdownBlock>),
    List {
        ordered_start: Option<u64>,
        items: Vec<MarkdownItem>,
    },
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

/// One list item, optionally a task-list checkbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownItem {
    pub task: Option<bool>,
    pub blocks: Vec<MarkdownBlock>,
}

/// Inline span with its source byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub text: String,
    pub kind: InlineKind,
    pub range: Range<usize>,
}

/// Inline formatting kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineKind {
    Text,
    Emphasis,
    Strong,
    Code,
    Link { destination: String },
    Math,
    Strikethrough,
    Muted,
}

/// Parse Markdown once into the source-ranged display model.
#[must_use]
pub fn parse_markdown(source: &str) -> MarkdownDocument {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_MATH;
    let events: Vec<(Event<'_>, Range<usize>)> = Parser::new_ext(source, options)
        .into_offset_iter()
        .collect();
    let mut index = 0;
    let blocks = parse_blocks(source, &events, &mut index, source.len());
    MarkdownDocument { blocks }
}

fn trim_range(source: &str, range: Range<usize>) -> Range<usize> {
    let mut end = range.end.min(source.len());
    let start = range.start.min(end);
    while end > start && matches!(source.as_bytes()[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    start..end
}

#[allow(clippy::too_many_lines)]
fn parse_blocks(
    source: &str,
    events: &[(Event<'_>, Range<usize>)],
    index: &mut usize,
    fallback_end: usize,
) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    while *index < events.len() {
        let (event, range) = &events[*index];
        match event {
            Event::End(_) => break,
            Event::Text(_)
            | Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::InlineHtml(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }) => {
                let start = range.start;
                let (spans, end) = collect_inline(events, index, None, start);
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Paragraph(spans),
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::Paragraph) => {
                let start = range.start;
                *index += 1;
                let (spans, end) = collect_inline(events, index, Some(TagEnd::Paragraph), start);
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Paragraph(spans),
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let start = range.start;
                *index += 1;
                let (spans, end) =
                    collect_inline(events, index, Some(TagEnd::Heading(*level)), start);
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Heading {
                        level: heading_level(*level),
                        spans,
                    },
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let start = range.start;
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .filter(|lang| !lang.is_empty())
                        .map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                *index += 1;
                let mut text = String::new();
                let mut end = range.end;
                while *index < events.len() {
                    match &events[*index] {
                        (Event::Text(value), _) => {
                            text.push_str(value);
                            end = events[*index].1.end;
                        }
                        (Event::End(TagEnd::CodeBlock), _) => {
                            end = events[*index].1.end;
                            *index += 1;
                            break;
                        }
                        _ => {
                            end = events[*index].1.end;
                        }
                    }
                    *index += 1;
                }
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::CodeBlock { language, text },
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Rule => {
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Rule,
                    range: trim_range(source, range.clone()),
                });
                *index += 1;
            }
            Event::Start(Tag::BlockQuote(_)) => {
                let start = range.start;
                *index += 1;
                let inner = parse_blocks(source, events, index, range.end);
                let end = events
                    .get(*index)
                    .map_or(range.end, |(_, closing)| closing.end);
                if matches!(
                    events.get(*index),
                    Some((Event::End(TagEnd::BlockQuote(_)), _))
                ) {
                    *index += 1;
                }
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::BlockQuote(inner),
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::List(ordered_start)) => {
                let start = range.start;
                *index += 1;
                let items = parse_items(source, events, index, *ordered_start);
                let end = events
                    .get(*index)
                    .map_or(range.end, |(_, closing)| closing.end);
                if matches!(events.get(*index), Some((Event::End(TagEnd::List(_)), _))) {
                    *index += 1;
                }
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::List {
                        ordered_start: *ordered_start,
                        items,
                    },
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::Table(_)) => {
                let start = range.start;
                *index += 1;
                let (header, rows) = parse_table(events, index);
                let end = events
                    .get(*index)
                    .map_or(range.end, |(_, closing)| closing.end);
                if matches!(events.get(*index), Some((Event::End(TagEnd::Table), _))) {
                    *index += 1;
                }
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Table { header, rows },
                    range: trim_range(source, start..end.max(start)),
                });
            }
            Event::Start(Tag::HtmlBlock) => {
                let start = range.start;
                *index += 1;
                let mut text = String::new();
                let mut end = range.end;
                while *index < events.len() {
                    match &events[*index] {
                        (Event::Html(value) | Event::Text(value), _) => {
                            text.push_str(value);
                            end = events[*index].1.end;
                        }
                        (Event::End(TagEnd::HtmlBlock), _) => {
                            end = events[*index].1.end;
                            *index += 1;
                            break;
                        }
                        _ => {}
                    }
                    *index += 1;
                }
                blocks.push(MarkdownBlock {
                    kind: MarkdownBlockKind::Paragraph(vec![InlineSpan {
                        text: neutralise_controls(text.trim_end()),
                        kind: InlineKind::Text,
                        range: trim_range(source, start..end.max(start)),
                    }]),
                    range: trim_range(source, start..end.max(start)),
                });
            }
            _ => {
                *index += 1;
            }
        }
    }
    let _ = fallback_end;
    blocks
}

const fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn neutralise_controls(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch == '\u{001b}' || (ch.is_control() && ch != '\n' && ch != '\t') {
                '·'
            } else {
                ch
            }
        })
        .collect()
}

fn span_kind(
    strong: usize,
    emphasis: usize,
    strikethrough: usize,
    link: Option<&String>,
) -> InlineKind {
    if let Some(destination) = link {
        return InlineKind::Link {
            destination: destination.clone(),
        };
    }
    if strong > 0 {
        InlineKind::Strong
    } else if emphasis > 0 {
        InlineKind::Emphasis
    } else if strikethrough > 0 {
        InlineKind::Strikethrough
    } else {
        InlineKind::Text
    }
}

const fn is_block_event(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Start(
            Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::BlockQuote(_)
                | Tag::CodeBlock(_)
                | Tag::List(_)
                | Tag::Item
                | Tag::Table(_)
                | Tag::HtmlBlock
        ) | Event::Rule
            | Event::End(_)
    )
}

#[allow(clippy::too_many_lines)]
fn collect_inline(
    events: &[(Event<'_>, Range<usize>)],
    index: &mut usize,
    end_tag: Option<TagEnd>,
    fallback_start: usize,
) -> (Vec<InlineSpan>, usize) {
    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut strong = 0usize;
    let mut emphasis = 0usize;
    let mut strikethrough = 0usize;
    let mut link: Option<String> = None;
    let mut link_start = fallback_start;
    let mut end = fallback_start;
    while *index < events.len() {
        let (event, range) = &events[*index];
        if end_tag.is_none() && is_block_event(event) {
            break;
        }
        if range.end > end {
            end = range.end;
        }
        match event {
            Event::End(tag) if end_tag.as_ref() == Some(tag) => {
                end = range.end;
                *index += 1;
                break;
            }
            Event::Start(Tag::Strong) => {
                strong += 1;
                *index += 1;
            }
            Event::End(TagEnd::Strong) => {
                strong = strong.saturating_sub(1);
                *index += 1;
            }
            Event::Start(Tag::Emphasis) => {
                emphasis += 1;
                *index += 1;
            }
            Event::End(TagEnd::Emphasis) => {
                emphasis = emphasis.saturating_sub(1);
                *index += 1;
            }
            Event::Start(Tag::Strikethrough) => {
                strikethrough += 1;
                *index += 1;
            }
            Event::End(TagEnd::Strikethrough) => {
                strikethrough = strikethrough.saturating_sub(1);
                *index += 1;
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some(dest_url.to_string());
                link_start = range.start;
                *index += 1;
            }
            Event::End(TagEnd::Link) => {
                if let Some(destination) = link.take()
                    && !destination.is_empty()
                {
                    spans.push(InlineSpan {
                        text: format!(" ({destination})"),
                        kind: InlineKind::Muted,
                        range: link_start..range.end,
                    });
                }
                *index += 1;
            }
            Event::Text(value) => {
                let text = neutralise_controls(value);
                if !text.is_empty() {
                    spans.push(InlineSpan {
                        kind: span_kind(strong, emphasis, strikethrough, link.as_ref()),
                        text,
                        range: nonempty_range(range, fallback_start),
                    });
                }
                *index += 1;
            }
            Event::Code(value) => {
                spans.push(InlineSpan {
                    kind: InlineKind::Code,
                    text: neutralise_controls(value),
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            Event::InlineMath(value) | Event::DisplayMath(value) => {
                spans.push(InlineSpan {
                    kind: InlineKind::Math,
                    text: crate::math::render_latex(value),
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            Event::Html(value) | Event::InlineHtml(value) => {
                spans.push(InlineSpan {
                    kind: InlineKind::Text,
                    text: neutralise_controls(value),
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            Event::SoftBreak => {
                spans.push(InlineSpan {
                    kind: InlineKind::Text,
                    text: String::from(" "),
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            Event::HardBreak => {
                spans.push(InlineSpan {
                    kind: InlineKind::Text,
                    text: String::from("\n"),
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            Event::Rule => {
                spans.push(InlineSpan {
                    kind: InlineKind::Text,
                    text: String::from("\u{2500}"),
                    range: range.clone(),
                });
                *index += 1;
            }
            Event::TaskListMarker(checked) => {
                spans.push(InlineSpan {
                    kind: InlineKind::Text,
                    text: if *checked {
                        String::from("[x] ")
                    } else {
                        String::from("[ ] ")
                    },
                    range: nonempty_range(range, fallback_start),
                });
                *index += 1;
            }
            _ => {
                end = range.end;
                *index += 1;
            }
        }
    }
    (spans, end)
}

fn nonempty_range(range: &Range<usize>, fallback_start: usize) -> Range<usize> {
    if range.start < range.end {
        range.clone()
    } else {
        fallback_start..fallback_start
    }
}

fn parse_items(
    source: &str,
    events: &[(Event<'_>, Range<usize>)],
    index: &mut usize,
    _ordered_start: Option<u64>,
) -> Vec<MarkdownItem> {
    let mut items = Vec::new();
    while *index < events.len() {
        match &events[*index] {
            (Event::End(TagEnd::List(_)), _) => break,
            (Event::Start(Tag::Item), range) => {
                let item_start = range.start;
                *index += 1;
                let mut task = None;
                if let Some((Event::TaskListMarker(checked), _)) = events.get(*index) {
                    task = Some(*checked);
                    *index += 1;
                }
                let blocks = parse_blocks(source, events, index, range.end);
                if matches!(events.get(*index), Some((Event::End(TagEnd::Item), _))) {
                    *index += 1;
                }
                items.push(MarkdownItem { task, blocks });
                let _ = item_start;
            }
            _ => *index += 1,
        }
    }
    items
}

fn cell_text(spans: &[InlineSpan]) -> String {
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    text.trim().to_owned()
}

fn parse_table_cells(events: &[(Event<'_>, Range<usize>)], index: &mut usize) -> Vec<String> {
    let mut cells = Vec::new();
    while *index < events.len() {
        match &events[*index] {
            (Event::End(TagEnd::TableRow | TagEnd::TableHead), _) => {
                *index += 1;
                break;
            }
            (Event::Start(Tag::TableCell), range) => {
                let start = range.start;
                *index += 1;
                let (spans, _) = collect_inline(events, index, Some(TagEnd::TableCell), start);
                cells.push(cell_text(&spans));
            }
            (Event::End(TagEnd::Table), _) => break,
            _ => *index += 1,
        }
    }
    cells
}

fn parse_table(
    events: &[(Event<'_>, Range<usize>)],
    index: &mut usize,
) -> (Vec<String>, Vec<Vec<String>>) {
    let mut header = Vec::new();
    let mut rows = Vec::new();
    while *index < events.len() {
        match &events[*index] {
            (Event::End(TagEnd::Table), _) => break,
            (Event::Start(Tag::TableHead), _) => {
                *index += 1;
                header = parse_table_cells(events, index);
            }
            (Event::Start(Tag::TableRow), _) => {
                *index += 1;
                rows.push(parse_table_cells(events, index));
            }
            _ => *index += 1,
        }
    }
    (header, rows)
}

#[cfg(test)]
mod tests {
    use super::{InlineKind, MarkdownBlockKind, parse_markdown};

    #[test]
    fn parses_commonmark_gfm_blocks_and_inline_ranges() {
        let source = "# Heading\n\npara with **bold** and *italic* and [docs](https://x) and `code`\n\n> quote\n\n- outer\n  - nested\n- [x] done\n\n1. one\n\n| Name | Value |\n|---|---|\n| alpha | one |\n\n```rust\nfn main() {}\n```\n\n---";
        let document = parse_markdown(source);
        assert!(matches!(
            document.blocks[0].kind,
            MarkdownBlockKind::Heading { level: 1, .. }
        ));
        assert!(source[document.blocks[0].range.clone()].starts_with("# Heading"));
        let MarkdownBlockKind::Paragraph(spans) = &document.blocks[1].kind else {
            panic!("paragraph");
        };
        assert!(
            spans
                .iter()
                .any(|span| span.kind == InlineKind::Strong && span.text == "bold")
        );
        assert!(
            spans
                .iter()
                .any(|span| span.kind == InlineKind::Emphasis && span.text == "italic")
        );
        assert!(
            spans
                .iter()
                .any(|span| span.kind == InlineKind::Code && span.text == "code")
        );
        assert!(
            spans
                .iter()
                .any(|span| matches!(span.kind, InlineKind::Link { .. }))
        );
        assert!(
            spans
                .iter()
                .any(|span| span.kind == InlineKind::Muted && span.text.contains("https://x"))
        );
        assert!(
            spans
                .iter()
                .any(|span| source[span.range.clone()].contains("bold") || span.range.is_empty())
        );
        assert!(matches!(
            document.blocks[2].kind,
            MarkdownBlockKind::BlockQuote(_)
        ));
        let MarkdownBlockKind::List {
            ordered_start,
            items,
        } = &document.blocks[3].kind
        else {
            panic!("list");
        };
        assert!(ordered_start.is_none());
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].task, Some(true));
        let nested = items[0].blocks.iter().any(|block| matches!(&block.kind, MarkdownBlockKind::List { items, .. } if items.len() == 1));
        assert!(nested, "nested list parsed");
        assert!(matches!(
            document.blocks[4].kind,
            MarkdownBlockKind::List {
                ordered_start: Some(1),
                ..
            }
        ));
        let MarkdownBlockKind::Table { header, rows } = &document.blocks[5].kind else {
            panic!("table");
        };
        assert_eq!(header, &vec!["Name".to_owned(), "Value".to_owned()]);
        assert_eq!(rows[0], vec!["alpha".to_owned(), "one".to_owned()]);
        let MarkdownBlockKind::CodeBlock { language, text } = &document.blocks[6].kind else {
            panic!("code");
        };
        assert_eq!(language.as_deref(), Some("rust"));
        assert!(text.contains("fn main()"));
        assert!(matches!(document.blocks[7].kind, MarkdownBlockKind::Rule));
    }

    #[test]
    fn inline_and_display_math_render_unicode() {
        let doc = parse_markdown("Inline $x^2$ and $$\\frac{1}{3}$$");
        let mut math = Vec::new();
        for block in &doc.blocks {
            if let MarkdownBlockKind::Paragraph(spans) = &block.kind {
                for span in spans {
                    if span.kind == InlineKind::Math {
                        math.push(span.text.clone());
                    }
                }
            }
        }
        assert_eq!(math, vec![String::from("x\u{00b2}"), String::from("1/3")]);
    }

    #[test]
    fn malformed_markdown_and_html_remain_literal_text() {
        let source = "partial `code and <script>alert(1)</script> \u{001b}[31m";
        let document = parse_markdown(source);
        let joined: String = document
            .blocks
            .iter()
            .flat_map(|block| match &block.kind {
                MarkdownBlockKind::Paragraph(spans) => spans
                    .iter()
                    .map(|span| span.text.clone())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert!(joined.contains("<script>"));
        assert!(!joined.contains('\u{001b}'));
        assert!(joined.contains("·[31m"));
    }
}
