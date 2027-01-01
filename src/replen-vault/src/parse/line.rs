//! Splitting a note into lines without losing a byte.
//!
//! This is the bottom of the parser and the reason round-tripping is exact. A
//! [`Line`] owns its raw bytes - text *and* terminator - and nothing downstream
//! ever rebuilds a line from tokens: the renderer concatenates the raws it was
//! given. A parser that reconstructed `text + "\n"` would silently convert a
//! CRLF note to LF, and the user's first edit would then show every line
//! changed. So the terminator is data here, not a formatting decision.
//!
//! Three terminators are recognised, because three exist in files people have
//! written: `\n`, `\r\n`, and a lone `\r` from a text editor that predates
//! Unix line endings. All three are preserved exactly as found.
//!
//! [`split`] partitions its input: every byte of the source belongs to exactly
//! one line, in order, and concatenating the raws returns the source. The
//! property is asserted directly in this module's tests, with the adversarial
//! inputs - empty text, a lone terminator, CRLF, a lone CR, and a file whose
//! last line has no terminator - because those are the cases where a splitter
//! that is "obviously fine" drops a byte.

/// One line of a note: its text and its terminator, verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    raw: String,
}

impl Line {
    /// A line with no terminator.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self { raw: text.into() }
    }

    /// The line exactly as it was read, terminator included.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// The line's text, without its terminator.
    #[must_use]
    pub fn text(&self) -> &str {
        let raw = self.raw.as_str();
        raw.strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .or_else(|| raw.strip_suffix('\r'))
            .unwrap_or(raw)
    }

    /// The terminator as written: `"\n"`, `"\r\n"`, `"\r"`, or `""` for a last
    /// line the author left unterminated.
    #[must_use]
    pub fn ending(&self) -> &str {
        let raw = self.raw.as_str();
        &raw[self.text().len()..]
    }

    /// Whether the line holds nothing but whitespace.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.text().trim().is_empty()
    }

    /// The text with its trailing whitespace removed, for parsing decisions.
    ///
    /// Only ever used to *decide* what a line is. The raw text is what gets
    /// rendered, so a decision made on trimmed text cannot change the bytes.
    #[must_use]
    pub fn trimmed(&self) -> &str {
        self.text().trim_end()
    }
}

/// Split `source` into lines, preserving every byte.
///
/// The result concatenates back to `source`: no byte is dropped and none is
/// invented. An empty source has no lines.
#[must_use]
pub fn split(source: &str) -> Vec<Line> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                index += 1;
                lines.push(Line {
                    raw: source[start..index].to_owned(),
                });
                start = index;
            }
            b'\r' => {
                index += 1;
                if index < bytes.len() && bytes[index] == b'\n' {
                    index += 1;
                }
                lines.push(Line {
                    raw: source[start..index].to_owned(),
                });
                start = index;
            }
            _ => index += 1,
        }
    }

    if start < bytes.len() {
        lines.push(Line {
            raw: source[start..].to_owned(),
        });
    }

    lines
}

/// Join lines back into the text they came from.
#[must_use]
pub fn join(lines: &[Line]) -> String {
    let mut out = String::with_capacity(lines.iter().map(|line| line.raw().len()).sum());
    for line in lines {
        out.push_str(line.raw());
    }
    out
}

/// The terminator that appears most often in `lines`, or `"\n"` when there is
/// none.
///
/// A note written by the tool uses this, so normalising a CRLF note does not
/// turn it into a whole-file diff for a reader on the platform that wrote it.
/// A tie resolves in favour of the first terminator seen, which is
/// deterministic because the lines are in file order.
#[must_use]
pub fn dominant_ending(lines: &[Line]) -> String {
    let mut crlf = 0;
    let mut lf = 0;
    let mut cr = 0;
    let mut first: Option<String> = None;

    for line in lines {
        let ending = line.ending();
        if ending.is_empty() {
            continue;
        }
        if first.is_none() {
            first = Some(ending.to_owned());
        }
        match ending {
            "\r\n" => crlf += 1,
            "\n" => lf += 1,
            _ => cr += 1,
        }
    }

    let best = crlf.max(lf).max(cr);
    if best == 0 {
        return String::from("\n");
    }
    if let Some(ending) = first {
        let count = match ending.as_str() {
            "\r\n" => crlf,
            "\n" => lf,
            _ => cr,
        };
        if count == best {
            return ending;
        }
    }
    if crlf == best {
        String::from("\r\n")
    } else if lf == best {
        String::from("\n")
    } else {
        String::from("\r")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every byte of the source is in exactly one line, in order.
    fn assert_partitions(source: &str) {
        let lines = split(source);
        assert_eq!(join(&lines), source, "split is not lossless for {source:?}");
        let total: usize = lines.iter().map(|line| line.raw().len()).sum();
        assert_eq!(total, source.len(), "split dropped a byte of {source:?}");
        for line in &lines {
            assert_eq!(
                format!("{}{}", line.text(), line.ending()),
                line.raw(),
                "text plus ending is not the raw line for {source:?}"
            );
        }
    }

    #[test]
    fn split_partitions_every_shape_of_input() {
        for source in [
            "",
            "\n",
            "\r\n",
            "\r",
            "a",
            "a\n",
            "a\r\n",
            "a\rb",
            "a\nb\r\nc\rd",
            "\n\n\n",
            "trailing   \n",
            "no newline at the end",
        ] {
            assert_partitions(source);
        }
    }

    #[test]
    fn an_empty_source_has_no_lines() {
        assert_eq!(split("").len(), 0);
    }

    #[test]
    fn an_unterminated_last_line_reports_an_empty_ending() {
        let lines = split("one\ntwo");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].text(), "two");
        assert_eq!(lines[1].ending(), "");
    }

    #[test]
    fn a_crlf_note_keeps_its_terminators() {
        let lines = split("a\r\nb\r\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text(), "a");
        assert_eq!(lines[0].ending(), "\r\n");
    }

    #[test]
    fn a_lone_cr_is_a_terminator_of_its_own() {
        let lines = split("a\rb\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].ending(), "\r");
        assert_eq!(lines[1].raw(), "b\n");
    }

    #[test]
    fn the_dominant_ending_is_the_one_the_note_uses() {
        assert_eq!(dominant_ending(&split("a\r\nb\r\nc\r\n")), "\r\n");
        assert_eq!(dominant_ending(&split("a\nb\n")), "\n");
        assert_eq!(dominant_ending(&split("a\rb\r")), "\r");
        assert_eq!(dominant_ending(&split("")), "\n");
        assert_eq!(dominant_ending(&split("only one line")), "\n");
        // A tie goes to the first terminator in file order, so the answer does
        // not depend on which counter the code happens to compare first.
        assert_eq!(dominant_ending(&split("a\r\nb\n")), "\r\n");
    }

    #[test]
    fn blankness_ignores_trailing_whitespace() {
        assert!(Line::new("  \t ").is_blank());
        assert!(!Line::new("> ").is_blank());
        assert!(!Line::new(" >").is_blank());
        assert!(!Line::new("# ").is_blank());
    }
}
