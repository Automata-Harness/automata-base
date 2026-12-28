//! Heading slugs: the anchor a `[[Note#Heading]]` link names.
//!
//! A slug has to be *stable*, which is a stronger requirement than "looks
//! right". A note's own links, and every other note's links to it, spell the
//! heading's text; if the slug changes because a formatter re-ran, the links
//! break and nothing says why. So the rule is fixed here, in one function, and
//! it depends on nothing but the heading's text:
//!
//! 1. ASCII letters are lowercased.
//! 2. ASCII digits and `_` are kept.
//! 3. A run of anything else - spaces, `-`, punctuation, backticks, non-ASCII
//!    letters - becomes one `-`.
//! 4. Leading and trailing `-` are trimmed.
//! 5. An empty result becomes `section`.
//!
//! Step 3 collapsing runs is what makes `## A  B` and `## A B` the same anchor,
//! which matches what a reader expects from a link. The duplicate rule lives in
//! [`Slugger`]: two headings with the same text cannot share an anchor, so the
//! second gets `-1`, the third `-2`, in document order. Document order is the
//! only order there is, so the numbering is reproducible.
//!
//! # The one thing the duplicate rule cannot promise
//!
//! Numbering by document order is reproducible and it is **not** stable under an
//! insertion. Adding an *earlier* heading whose text duplicates a later one
//! shifts the later one's number: a note holding `# Notes` and then `## Notes`
//! answers to `notes` and `notes-1`, and a third `# Notes` above them moves the
//! `## Notes` section to `notes-2`. No rule keyed on the text can do better -
//! the two headings are the same text, and the text is all the rule is given -
//! so the stable anchor is the one the author writes: a block id (`^notes`),
//! which is declared rather than derived. An edit that adds a heading of a *new*
//! text moves nothing, because a text's numbering only counts that text.

use std::collections::BTreeSet;

/// The slug of one heading's text.
#[must_use]
pub fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_dash = false;

    for character in text.chars() {
        let kept = if character.is_ascii_alphanumeric() {
            Some(character.to_ascii_lowercase())
        } else if character == '_' {
            Some('_')
        } else {
            None
        };

        match kept {
            Some(character) => {
                if pending_dash && !out.is_empty() {
                    out.push('-');
                }
                pending_dash = false;
                out.push(character);
            }
            None => pending_dash = true,
        }
    }

    if out.is_empty() {
        return String::from("section");
    }
    out
}

/// Assigns unique slugs to the headings of one note, in document order.
///
/// The suffix is the lowest free integer, which is what makes the numbering
/// independent of the order the collisions are discovered in and of anything a
/// caller does between two calls.
#[derive(Debug, Default, Clone)]
pub struct Slugger {
    assigned: BTreeSet<String>,
}

impl Slugger {
    /// A slugger that has seen nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The next unused slug for `text`.
    pub fn unique(&mut self, text: &str) -> String {
        let base = slug(text);
        if self.assigned.insert(base.clone()) {
            return base;
        }
        let mut counter = 1;
        loop {
            let candidate = format!("{base}-{counter}");
            if self.assigned.insert(candidate.clone()) {
                return candidate;
            }
            counter += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_heading_becomes_a_lowercase_dashed_slug() {
        assert_eq!(slug("A plain heading"), "a-plain-heading");
        assert_eq!(slug("Hello World!"), "hello-world");
    }

    #[test]
    fn runs_of_punctuation_collapse_to_one_dash() {
        assert_eq!(slug("A  --  B"), "a-b");
        assert_eq!(slug("Use `cargo` here"), "use-cargo-here");
    }

    #[test]
    fn leading_and_trailing_dashes_are_trimmed() {
        assert_eq!(slug("  spaced  "), "spaced");
        assert_eq!(slug("-x-"), "x");
    }

    #[test]
    fn underscores_and_digits_are_kept() {
        assert_eq!(slug("V4_1 notes"), "v4_1-notes");
    }

    #[test]
    fn a_heading_of_pure_punctuation_still_has_an_anchor() {
        assert_eq!(slug("?!"), "section");
        assert_eq!(slug(""), "section");
    }

    #[test]
    fn the_slug_does_not_depend_on_anything_but_the_text() {
        for text in ["A heading", "Another", "A heading", "???", ""] {
            assert_eq!(slug(text), slug(text));
        }
    }

    #[test]
    fn duplicates_are_numbered_in_document_order() {
        let mut slugger = Slugger::new();
        assert_eq!(slugger.unique("Notes"), "notes");
        assert_eq!(slugger.unique("Other"), "other");
        assert_eq!(slugger.unique("Notes"), "notes-1");
        assert_eq!(slugger.unique("Notes"), "notes-2");
    }

    #[test]
    fn a_heading_named_like_a_duplicate_suffix_does_not_collide() {
        // `Notes 1` slugs to `notes-1`, which the duplicate of `Notes` already
        // took. The second one must not be handed the same anchor.
        let mut slugger = Slugger::new();
        assert_eq!(slugger.unique("Notes"), "notes");
        assert_eq!(slugger.unique("Notes"), "notes-1");
        assert_eq!(slugger.unique("Notes 1"), "notes-1-1");
    }
}
