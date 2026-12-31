//! Shared source-range text selection and Unicode boundary helpers.
//!
//! Selection endpoints are byte offsets in the source text, not screen cells or
//! wrapped rows. Movement and word selection follow Unicode grapheme and word
//! boundaries so combining marks, CJK text and emoji stay intact.

use unicode_segmentation::UnicodeSegmentation;

/// Direction of a grapheme or word focus movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionDirection {
    /// Move toward the end of the source.
    Forward,
    /// Move toward the start of the source.
    Backward,
}

/// Whether a selection movement collapses or extends the anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectionExtent {
    /// Collapse the selection to the moved focus.
    Collapse,
    /// Keep the anchor and extend to the moved focus.
    Extend,
}

/// A source-text selection in byte offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct SourceSelection {
    pub anchor: usize,
    pub focus: usize,
}

impl SourceSelection {
    /// Construct a selection from byte offsets.
    #[must_use]
    pub const fn new(anchor: usize, focus: usize) -> Self {
        Self { anchor, focus }
    }

    /// Ordered start/end byte offsets.
    #[must_use]
    pub const fn normalized(self) -> (usize, usize) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    /// Whether the selection has no source range.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.anchor == self.focus
    }

    /// Slice the selected source range, snapping endpoints to grapheme boundaries.
    #[must_use]
    pub fn selected(self, source: &str) -> Option<&str> {
        let (from, to) = self.normalized();
        let from = snap_to_grapheme_boundary(source, from);
        let to = snap_to_grapheme_boundary(source, to);
        source.get(from..to)
    }

    /// Move the focus by one grapheme; collapse unless extending.
    #[must_use]
    pub fn move_grapheme(
        self,
        source: &str,
        direction: MotionDirection,
        extent: SelectionExtent,
    ) -> Self {
        let focus = match direction {
            MotionDirection::Forward => grapheme_right(source, self.focus),
            MotionDirection::Backward => grapheme_left(source, self.focus),
        };
        self.with_focus(source, focus, extent)
    }

    /// Move the focus by one Unicode word; collapse unless extending.
    #[must_use]
    pub fn move_word(
        self,
        source: &str,
        direction: MotionDirection,
        extent: SelectionExtent,
    ) -> Self {
        let focus = match direction {
            MotionDirection::Forward => word_right(source, self.focus),
            MotionDirection::Backward => word_left(source, self.focus),
        };
        self.with_focus(source, focus, extent)
    }

    fn with_focus(self, source: &str, focus: usize, extent: SelectionExtent) -> Self {
        match extent {
            SelectionExtent::Extend => Self {
                anchor: snap_to_grapheme_boundary(source, self.anchor),
                focus,
            },
            SelectionExtent::Collapse => Self {
                anchor: focus,
                focus,
            },
        }
    }

    /// Select the Unicode word containing the byte offset.
    #[must_use]
    pub fn select_word_at(source: &str, byte: usize) -> Self {
        let focus = snap_to_grapheme_boundary(source, byte);
        let (start, end) = word_bounds_at(source, focus);
        Self::new(start, end)
    }
}

fn grapheme_bounds(text: &str) -> Vec<usize> {
    let mut bounds = vec![0];
    let mut offset = 0;
    for grapheme in text.graphemes(true) {
        offset += grapheme.len();
        bounds.push(offset);
    }
    bounds
}

/// Largest grapheme boundary at or before the byte offset.
#[must_use]
pub fn snap_to_grapheme_boundary(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    grapheme_bounds(source)
        .into_iter()
        .rev()
        .find(|boundary| *boundary <= byte)
        .unwrap_or(0)
}

/// Previous grapheme boundary before the offset.
#[must_use]
pub fn grapheme_left(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    grapheme_bounds(source)
        .into_iter()
        .rev()
        .find(|boundary| *boundary < byte)
        .unwrap_or(0)
}

/// Next grapheme boundary after the offset.
#[must_use]
pub fn grapheme_right(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    grapheme_bounds(source)
        .into_iter()
        .find(|boundary| *boundary > byte)
        .unwrap_or(source.len())
}

/// One grapheme with its source byte range and whitespace flag.
pub struct GraphemeSpan {
    pub start: usize,
    pub end: usize,
    pub is_whitespace: bool,
}

/// Split source into grapheme ranges.
#[must_use]
pub fn grapheme_spans(source: &str) -> Vec<GraphemeSpan> {
    let mut spans = Vec::new();
    let mut offset = 0;
    for grapheme in source.graphemes(true) {
        let end = offset + grapheme.len();
        spans.push(GraphemeSpan {
            start: offset,
            end,
            is_whitespace: grapheme.chars().all(char::is_whitespace),
        });
        offset = end;
    }
    spans
}

fn grapheme_index_at(spans: &[GraphemeSpan], byte: usize) -> usize {
    spans
        .iter()
        .position(|span| span.start >= byte)
        .unwrap_or(spans.len())
}

fn word_bounds_at(source: &str, byte: usize) -> (usize, usize) {
    let spans = grapheme_spans(source);
    let boundary = snap_to_grapheme_boundary(source, byte);
    let index = spans
        .iter()
        .position(|span| span.start <= boundary && boundary < span.end)
        .or_else(|| spans.iter().rposition(|span| span.start < boundary));
    let Some(index) = index else {
        return (boundary, boundary);
    };
    if spans[index].is_whitespace {
        return (spans[index].start, spans[index].end);
    }
    let mut start = index;
    while start > 0 && !spans[start - 1].is_whitespace {
        start -= 1;
    }
    let mut end = index + 1;
    while end < spans.len() && !spans[end].is_whitespace {
        end += 1;
    }
    (spans[start].start, spans[end - 1].end)
}

/// Previous word boundary before the offset, using grapheme boundaries.
#[must_use]
pub fn word_left(source: &str, byte: usize) -> usize {
    let spans = grapheme_spans(source);
    let target = snap_to_grapheme_boundary(source, byte);
    let mut index = grapheme_index_at(&spans, target);
    while index > 0 && spans[index - 1].is_whitespace {
        index -= 1;
    }
    while index > 0 && !spans[index - 1].is_whitespace {
        index -= 1;
    }
    spans.get(index).map_or(source.len(), |span| span.start)
}

/// Next word boundary after the offset, using grapheme boundaries.
#[must_use]
pub fn word_right(source: &str, byte: usize) -> usize {
    let spans = grapheme_spans(source);
    let target = snap_to_grapheme_boundary(source, byte);
    let mut index = grapheme_index_at(&spans, target);
    while index < spans.len() && !spans[index].is_whitespace {
        index += 1;
    }
    while index < spans.len() && spans[index].is_whitespace {
        index += 1;
    }
    spans.get(index).map_or(source.len(), |span| span.start)
}

/// Byte offset of the start of the line containing the byte offset.
#[must_use]
pub fn line_start(source: &str, byte: usize) -> usize {
    let byte = snap_to_grapheme_boundary(source, byte);
    source[..byte].rfind('\n').map_or(0, |index| index + 1)
}

/// Byte offset of the end of the line containing the byte offset.
#[must_use]
pub fn line_end(source: &str, byte: usize) -> usize {
    let byte = snap_to_grapheme_boundary(source, byte);
    source[byte..]
        .find('\n')
        .map_or(source.len(), |index| byte + index)
}

#[cfg(test)]
mod tests {
    use super::{
        MotionDirection, SelectionExtent, SourceSelection, grapheme_left, grapheme_right, line_end,
        line_start, snap_to_grapheme_boundary, word_left, word_right,
    };

    #[test]
    fn grapheme_movement_keeps_combining_marks_and_emoji_whole() {
        let text = "e\u{301}x🙂";
        let e_cluster = "e\u{301}".len();
        assert_eq!(grapheme_right(text, 0), e_cluster);
        assert_eq!(grapheme_left(text, e_cluster), 0);
        assert_eq!(snap_to_grapheme_boundary(text, 1), 0);
        let x_end = e_cluster + 1;
        assert_eq!(grapheme_right(text, e_cluster), x_end);
        assert_eq!(grapheme_right(text, x_end), text.len());
        let mut selection = SourceSelection::new(0, 0);
        selection =
            selection.move_grapheme(text, MotionDirection::Forward, SelectionExtent::Extend);
        assert_eq!(selection.selected(text), Some("e\u{301}"));
    }

    #[test]
    fn word_boundaries_handle_unicode_cjk_and_combining_marks() {
        let text = "alpha beta  gamma";
        assert_eq!(word_right(text, 0), 6);
        assert_eq!(word_right(text, 6), 12);
        assert_eq!(word_left(text, 16), 12);
        assert_eq!(word_left(text, 5), 0);
        let unicode = "cafe\u{301} 東京";
        let cafe_len = "cafe\u{301}".len();
        assert_eq!(word_right(unicode, 0), cafe_len + 1);
        assert_eq!(word_left(unicode, unicode.len()), cafe_len + 1);
        let selected = SourceSelection::select_word_at(unicode, 2);
        assert_eq!(selected.selected(unicode), Some("cafe\u{301}"));
        let tokyo = SourceSelection::select_word_at(unicode, cafe_len + 2);
        assert_eq!(tokyo.selected(unicode), Some("東京"));
    }

    #[test]
    fn source_selection_slices_independent_of_screen_rows() {
        let source = "line one\n日本語 line two";
        let nl = source.find('\n').unwrap_or_else(|| panic!("{}", "newline"));
        assert_eq!(line_start(source, nl + 2), nl + 1);
        assert_eq!(line_end(source, nl + 2), source.len());
        let start = source.find("日本語").unwrap_or_else(|| panic!("{}", "cjk"));
        let selection = SourceSelection::new(start, start + "日本語".len());
        assert_eq!(selection.normalized(), (start, start + "日本語".len()));
        assert_eq!(selection.selected(source), Some("日本語"));
        let reversed = SourceSelection::new(start + "日本語".len(), start);
        assert_eq!(reversed.selected(source), Some("日本語"));
        let collapsed = SourceSelection::new(start, start).move_word(
            source,
            MotionDirection::Forward,
            SelectionExtent::Collapse,
        );
        assert_eq!(collapsed.anchor, collapsed.focus);
    }
}
