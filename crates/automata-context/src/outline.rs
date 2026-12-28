// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where each part of a compiled request came from.
//!
//! A compiled request is one list of messages, but a reader wants to navigate
//! it by origin: the system instructions, the REPL-Tools guide, the user's
//! prompt, tool results, a shown context part. An outline entry names one such
//! block and the line span it occupies inside the request message it came from.

/// One labelled block of a compiled request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextBlock {
    /// Stable identifier inside one compiled request.
    pub id: String,
    /// Human-readable label shown by the client outline.
    pub label: String,
    /// Block category: system, tools, repl-tools, skills, plan, context,
    /// retrieval, activated, artifacts, user, assistant, tool.
    pub kind: String,
    /// Provider role carrying the block.
    pub role: String,
    /// Index into the compiled request's messages.
    pub message: usize,
    /// First line of the block inside that message (zero-based).
    pub start_line: usize,
    /// Last line of the block inside that message, inclusive.
    pub end_line: usize,
    /// Approximate source characters in the span.
    pub chars: usize,
    /// First non-empty line, bounded for a jump-list preview.
    pub preview: String,
}

/// First non-empty line of a text slice, bounded to a short preview.
pub fn preview_of(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut out = String::new();
    for ch in line.chars().take(96) {
        out.push(ch);
    }
    if line.chars().count() > 96 {
        out.push('\u{2026}');
    }
    out
}
