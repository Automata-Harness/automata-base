//! Path globs: does a scope name this path?
//!
//! The plan's [`Glob`](crate::replen_plan::Glob) guarantees that a scope cannot climb out of
//! the workspace. This module answers the one question its callers ask about
//! such a value: does the scope name this path? `replen-graph` asks it to seed a
//! scope closure, `replen-scheduler` asks it to seed an impact set, and
//! `replen-coverage` asks it to resolve a path selector. Every caller calls
//! [`matches()`], so one grammar answers all three. The scheduler's second
//! question - can two scopes name one path - reads the same grammar through
//! [`class_at`], because a class must not have two parsers.
//!
//! # The semantics
//!
//! A pattern is `/`-separated segments. `*` and `?` match inside one segment,
//! `[abc]` and `[a-z]` are character classes, and a segment that is exactly
//! `**` matches zero or more whole segments. There is no escape character,
//! because the plan's glob validator refuses a backslash; a malformed class is
//! a literal `[`. A range whose endpoints are reversed is read as the ascending
//! range (`[z-a]` is `[a-z]`): the validator checks the path and not the class
//! syntax, so the spelling is legal and must have one answer.
//!
//! Matching is case-sensitive and anchored at both ends: a scope claims a whole
//! path, not a substring of one.

/// Whether `pattern` names `path`.
///
/// Both are relative, `/`-separated paths. Matching is case-sensitive and
/// anchored at both ends: a scope is a claim about a whole path, not a
/// substring of one.
#[must_use]
pub fn matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments_match(&pattern, &path)
}

fn segments_match(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first().copied(), path.first().copied()) {
        (None, None) => true,
        (Some("**"), _) => {
            segments_match(&pattern[1..], path)
                || (!path.is_empty() && segments_match(pattern, &path[1..]))
        }
        (Some(_), None) | (None, Some(_)) => false,
        (Some(segment), Some(part)) => {
            segment_matches(segment, part) && segments_match(&pattern[1..], &path[1..])
        }
    }
}

/// Whether one path segment matches one pattern segment.
fn segment_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let width = text.len();
    let mut table = vec![vec![false; width + 1]; pattern.len() + 1];
    table[0][0] = true;

    let mut index = 0;
    while index < pattern.len() {
        match pattern[index] {
            '*' => {
                for column in 0..=width {
                    table[index + 1][column] =
                        table[index][column] || (column > 0 && table[index + 1][column - 1]);
                }
                index += 1;
            }
            '?' => {
                for column in 1..=width {
                    table[index + 1][column] = table[index][column - 1];
                }
                index += 1;
            }
            '[' => {
                if let Some((class, next)) = class_at(&pattern, index) {
                    for column in 1..=width {
                        table[next][column] =
                            table[index][column - 1] && class.matches(text[column - 1]);
                    }
                    index = next;
                } else {
                    for column in 1..=width {
                        table[index + 1][column] =
                            table[index][column - 1] && text[column - 1] == '[';
                    }
                    index += 1;
                }
            }
            literal => {
                for column in 1..=width {
                    table[index + 1][column] =
                        table[index][column - 1] && text[column - 1] == literal;
                }
                index += 1;
            }
        }
    }
    table[pattern.len()][width]
}

/// Read a character class starting at `start`, which must be `[`.
///
/// Returns the class and the index just past its closing `]`. A class whose
/// closing bracket is missing is `None`, and the caller treats the `[` as a
/// literal; that matches what a shell does with a malformed bracket.
///
/// This is the one class grammar in the workspace. [`matches()`] reads it while
/// matching one pattern against one path, and `crate::replen_scheduler::glob::overlap`
/// reads it while asking whether two patterns can name one path: the second
/// question is a relation over classes, not a second parser.
#[must_use]
pub fn class_at(pattern: &[char], start: usize) -> Option<(CharClass, usize)> {
    let mut index = start.checked_add(1)?;
    let negated = matches!(pattern.get(index), Some('!' | '^'));
    if negated {
        index += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while index < pattern.len() {
        match pattern[index] {
            ']' if !first => return Some((CharClass { negated, ranges }, index + 1)),
            ']' => {
                ranges.push((']', ']'));
                index += 1;
            }
            low => {
                if index + 2 < pattern.len()
                    && pattern[index + 1] == '-'
                    && pattern[index + 2] != ']'
                {
                    let high = pattern[index + 2];
                    if low <= high {
                        ranges.push((low, high));
                    } else {
                        ranges.push((high, low));
                    }
                    index += 3;
                } else {
                    ranges.push((low, low));
                    index += 1;
                }
            }
        }
        first = false;
    }
    None
}

/// A character class, `[...]`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CharClass {
    negated: bool,
    ranges: Vec<(char, char)>,
}

impl CharClass {
    /// Whether the class accepts `character`.
    #[must_use]
    pub fn matches(&self, character: char) -> bool {
        let inside = self
            .ranges
            .iter()
            .any(|(low, high)| *low <= character && character <= *high);
        inside != self.negated
    }

    /// Whether the class is negated, `[!...]` or `[^...]`.
    #[must_use]
    pub const fn is_negated(&self) -> bool {
        self.negated
    }

    /// The inclusive character ranges the class holds, each ascending.
    ///
    /// A reversed range such as `[z-a]` is stored as `('a', 'z')`, so a reader
    /// comparing two classes never has to know which spelling produced one.
    #[must_use]
    pub fn ranges(&self) -> &[(char, char)] {
        &self.ranges
    }
}

#[cfg(test)]
mod tests {
    use super::{CharClass, class_at, matches};

    #[test]
    fn a_reversed_class_range_is_the_ascending_range() {
        // The glob validator checks the path, not the class syntax, so `[z-a]`
        // is a legal scope. It is read as `[a-z]`: one legal spelling has one
        // answer, whichever caller asks.
        assert!(matches("a/[z-a]", "a/m"));
        assert!(matches("a/[z-a]", "a/z"));
        assert!(!matches("a/[z-a]", "a/M"));
    }

    #[test]
    fn a_leading_bracket_in_a_class_is_a_literal() {
        // `[]]` is the class holding `]`, as in a shell. The other reading, an
        // empty class, would make the same spelling select nothing.
        assert!(matches("a/[]]", "a/]"));
        assert!(!matches("a/[]]", "a/b"));
    }

    #[test]
    fn a_negated_class_excludes_what_it_holds() {
        // `!` and `^` are the two spellings of one negation, and neither is a
        // member of the class it negates.
        for pattern in ["a/[!c]", "a/[^c]"] {
            assert!(matches(pattern, "a/a"), "{pattern} should name a/a");
            assert!(matches(pattern, "a/b"), "{pattern} should name a/b");
            assert!(!matches(pattern, "a/c"), "{pattern} should not name a/c");
        }
    }

    #[test]
    fn the_class_parser_answers_its_three_corners() {
        // The three spellings every caller must agree on: a reversed range is
        // the ascending one, a leading `]` is a member, and a negated class
        // excludes its members. Read through `class_at` directly, so a caller
        // that asks the grammar a second question gets the same answers.
        let reversed = class("a/[z-a]");
        assert_eq!(reversed.ranges(), &[('a', 'z')][..]);
        assert!(!reversed.is_negated());
        assert!(reversed.matches('m'));

        let leading = class("a/[]]");
        assert_eq!(leading.ranges(), &[(']', ']')][..]);
        assert!(!leading.is_negated());
        assert!(leading.matches(']'));

        let negated = class("a/[!c]");
        assert_eq!(negated.ranges(), &[('c', 'c')][..]);
        assert!(negated.is_negated());
        assert!(!negated.matches('c'));
        assert!(negated.matches('a'));
    }

    /// The one class the pattern `a/<class>` carries, read by the shared parser.
    fn class(pattern: &str) -> CharClass {
        let characters: Vec<char> = pattern.chars().collect();
        let start = characters
            .iter()
            .position(|character| *character == '[')
            .unwrap_or_else(|| panic!("the fixture `{pattern}` has no class"));
        match class_at(&characters, start) {
            Some((class, _)) => class,
            None => panic!("the fixture `{pattern}` should parse as a class"),
        }
    }
}
