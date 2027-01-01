//! Byte spans, and the one conversion to the graph's line and column range.
//!
//! # Why a byte span exists at all
//!
//! tree-sitter reports node ranges as byte offsets, and a byte offset is the
//! only position in a UTF-8 document that is unambiguous: a character offset
//! depends on how the reader counted, and a line and column depends on both the
//! line split and the unit of the column. So the extractor's own type is a
//! [`Span`] of bytes, and everything user-facing is derived from it here.
//!
//! # What a column means
//!
//! [`Range`]'s columns are **UTF-8 byte offsets within the line**, which is
//! what SCIP means by a character position and what the precise tier therefore
//! writes. The two tiers must agree on the column of the same token, or a
//! symbol the approximate tier found and the precise tier confirmed would be
//! two rows rather than one. A test with a multi-byte character before a symbol
//! pins this: a character-based column would be smaller than the byte-based one
//! there, and the test asserts the byte-based one.
//!
//! [`Span::start`] and [`Span::end`] are half-open and zero-based, matching
//! `Range`.

use crate::replen_graph::{GraphError, Range};

/// A half-open byte range in a source file.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Span {
    start: usize,
    end: usize,
}

impl Span {
    /// The bytes `start..end`.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// The first byte.
    #[must_use]
    pub const fn start(self) -> usize {
        self.start
    }

    /// One past the last byte.
    #[must_use]
    pub const fn end(self) -> usize {
        self.end
    }

    /// How many bytes the span covers.
    #[must_use]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Whether the span covers nothing.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Whether `offset` is inside the span.
    #[must_use]
    pub const fn contains_offset(self, offset: usize) -> bool {
        offset >= self.start && offset < self.end
    }

    /// Whether `other` is inside this span, endpoints included.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        other.start >= self.start && other.end <= self.end
    }

    /// The text this span covers, when the span is on character boundaries.
    ///
    /// `None` rather than a panic: a span that is not on a boundary is a defect
    /// in whatever produced it, and a caller reading a file has no business
    /// aborting over one.
    #[must_use]
    pub fn text(self, source: &str) -> Option<&str> {
        source.get(self.start..self.end)
    }
}

/// Where every line starts, so a byte offset becomes a line and a column.
#[derive(Clone, Debug)]
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    /// Index the lines of `source`.
    ///
    /// A trailing newline does not open a line of its own: the last line ends
    /// at the last byte, so an offset equal to the source length maps to the
    /// end of the last line rather than to a line that holds nothing.
    #[must_use]
    pub fn new(source: &str) -> Self {
        let mut starts = vec![0];
        for (offset, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(offset + 1);
            }
        }
        Self { starts }
    }

    /// How many lines the source has.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// The zero-based line and the zero-based byte column of `offset`.
    #[must_use]
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        let line = match self.starts.binary_search(&offset) {
            Ok(exact) => exact,
            Err(next) => next.saturating_sub(1),
        };
        let start = self.starts.get(line).copied().unwrap_or(0);
        (line, offset.saturating_sub(start))
    }

    /// The graph range a span covers.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Number`] when a line number or a byte column does
    /// not fit the graph's `u32` column. The column is the offset within its
    /// line, so this needs a line or a span more than four gigabytes into the
    /// source; [`LineIndex::range`] refuses it rather than wrapping the
    /// position into a different line. Returns [`GraphError::InvalidRange`]
    /// when `span` ends before it starts, which [`Span::new`] permits and no
    /// producer in this crate spells.
    pub fn range(&self, span: Span) -> Result<Range, GraphError> {
        let (start_line, start_col) = self.line_col(span.start());
        let (end_line, end_col) = self.line_col(span.end());
        Range::new(
            column(start_line)?,
            column(start_col)?,
            column(end_line)?,
            column(end_col)?,
        )
    }
}

/// A position component as the graph stores it.
fn column(value: usize) -> Result<u32, GraphError> {
    u32::try_from(value).map_err(|_| GraphError::Number {
        field: "range position",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_and_column_are_bytes() -> Result<(), GraphError> {
        let source = "ab\ncd\n";
        let index = LineIndex::new(source);
        assert_eq!(index.line_count(), 3);
        assert_eq!(index.line_col(0), (0, 0));
        assert_eq!(index.line_col(2), (0, 2));
        assert_eq!(index.line_col(3), (1, 0));
        assert_eq!(index.line_col(6), (2, 0));
        let range = index.range(Span::new(3, 5))?;
        assert_eq!(range.start_line, 1);
        assert_eq!(range.start_col, 0);
        assert_eq!(range.end_line, 1);
        assert_eq!(range.end_col, 2);
        Ok(())
    }

    #[test]
    fn a_multibyte_character_costs_its_bytes() -> Result<(), GraphError> {
        // `é` is two bytes, so the byte column of `x` is 2 while a character
        // column would be 1. The range carries the byte column.
        let source = "é x\n";
        let index = LineIndex::new(source);
        assert_eq!(index.line_col(3), (0, 3));
        let range = index.range(Span::new(3, 4))?;
        assert_eq!(range.start_col, 3);
        assert_eq!(range.end_col, 4);
        Ok(())
    }

    #[test]
    fn a_span_past_the_u32_column_is_refused() {
        // The last line starts at zero, so a span four gigabytes in names a
        // byte column no `u32` can hold. The refusal is the point: wrapping the
        // column would put the symbol on a different line of the same file.
        let index = LineIndex::new("x");
        let too_far = u32::MAX as usize + 1;
        assert!(matches!(
            index.range(Span::new(too_far, too_far + 1)),
            Err(GraphError::Number {
                field: "range position"
            })
        ));
    }

    #[test]
    fn a_reversed_span_is_refused() {
        // `Span::new` does not order its ends, and `Range::new` does: an end
        // before its start is `InvalidRange`, not a clamped range.
        let index = LineIndex::new("abcd");
        assert!(matches!(
            index.range(Span::new(3, 1)),
            Err(GraphError::InvalidRange {
                start_line: 0,
                start_col: 3,
                end_line: 0,
                end_col: 1,
            })
        ));
    }

    #[test]
    fn a_span_reads_its_own_text() {
        let span = Span::new(2, 5);
        assert_eq!(span.text("abcdef"), Some("cde"));
        assert!(span.contains(Span::new(2, 5)));
        assert!(!span.contains(Span::new(1, 5)));
        assert!(span.contains_offset(4));
        assert!(!span.contains_offset(5));
        assert_eq!(span.len(), 3);
        assert!(Span::new(4, 4).is_empty());
    }
}
