//! Path globs: can two scopes meet?
//!
//! The plan's [`Glob`] guarantees that a scope cannot climb out of the
//! workspace; this module answers the question the scheduler asks about two
//! such values: can they name one path? Two items whose scopes meet are
//! serialized even when their dependency graphs do not touch.
//!
//! Whether one scope names one path is the plan's question, answered by
//! [`crate::replen_plan::matches()`], and the scheduler uses that same function to turn
//! an item's scope into graph seeds. This module owns only the overlap
//! relation, and it reads character classes through
//! [`crate::replen_plan::glob::class_at`] so the grammar has one parser.
//!
//! # The semantics
//!
//! A pattern is `/`-separated segments. `*` and `?` match inside one segment,
//! `[abc]` and `[a-z]` are character classes, and a segment that is exactly
//! `**` matches zero or more whole segments. There is no escape character,
//! because the plan's glob validator refuses a backslash; a malformed class is
//! a literal `[`.
//!
//! [`overlap`] is exact for patterns made of literals, `*` and `?`, and for a
//! class against a literal. Two classes are compared conservatively: a negated
//! class overlaps every other class, because proving that two negations are
//! disjoint costs more than serializing one wave. A false positive makes the
//! scheduler slower, never a collision.

use crate::replen_plan::Glob;
use crate::replen_plan::glob::{CharClass, class_at};

/// Whether two scope globs can name the same path.
#[must_use]
pub fn overlap(one: &Glob, other: &Glob) -> bool {
    let one: Vec<&str> = one.as_str().split('/').collect();
    let other: Vec<&str> = other.as_str().split('/').collect();
    segments_overlap(&one, &other)
}

fn segments_overlap(one: &[&str], other: &[&str]) -> bool {
    match (one.first().copied(), other.first().copied()) {
        (None, None) => true,
        (Some("**"), _) => {
            segments_overlap(&one[1..], other)
                || (!other.is_empty() && segments_overlap(one, &other[1..]))
        }
        (_, Some("**")) => {
            segments_overlap(one, &other[1..])
                || (!one.is_empty() && segments_overlap(&one[1..], other))
        }
        (Some(a), Some(b)) => {
            segment_patterns_intersect(a, b) && segments_overlap(&one[1..], &other[1..])
        }
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// Whether two path-segment patterns can match one string.
fn segment_patterns_intersect(one: &str, other: &str) -> bool {
    let one: Vec<char> = one.chars().collect();
    let other: Vec<char> = other.chars().collect();
    let one = tokens(&one);
    let other = tokens(&other);
    let mut memo = vec![vec![None; other.len() + 1]; one.len() + 1];
    patterns_intersect_at(&one, &other, 0, 0, &mut memo)
}

fn patterns_intersect_at(
    one: &[Token],
    other: &[Token],
    left: usize,
    right: usize,
    memo: &mut [Vec<Option<bool>>],
) -> bool {
    if let Some(known) = memo[left][right] {
        return known;
    }
    let answer = match (one.get(left), other.get(right)) {
        (None, None) => true,
        (Some(Token::Star), _) => {
            patterns_intersect_at(one, other, left + 1, right, memo)
                || (right < other.len() && patterns_intersect_at(one, other, left, right + 1, memo))
        }
        (_, Some(Token::Star)) => {
            patterns_intersect_at(one, other, left, right + 1, memo)
                || (left < one.len() && patterns_intersect_at(one, other, left + 1, right, memo))
        }
        (Some(first), Some(second)) => {
            compatible(first, second)
                && patterns_intersect_at(one, other, left + 1, right + 1, memo)
        }
        (Some(_), None) | (None, Some(_)) => false,
    };
    memo[left][right] = Some(answer);
    answer
}

/// One token of a segment pattern, after character classes are read.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Token {
    /// `*`: any run of characters, including none.
    Star,
    /// `?`: exactly one character.
    Any,
    /// A literal character.
    Literal(char),
    /// `[a-z]`, `[!abc]`, and their friends.
    Class(CharClass),
}

fn tokens(pattern: &[char]) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < pattern.len() {
        match pattern[index] {
            '*' => {
                if tokens.last() != Some(&Token::Star) {
                    tokens.push(Token::Star);
                }
                index += 1;
            }
            '?' => {
                tokens.push(Token::Any);
                index += 1;
            }
            '[' => {
                if let Some((class, next)) = class_at(pattern, index) {
                    tokens.push(Token::Class(class));
                    index = next;
                } else {
                    tokens.push(Token::Literal('['));
                    index += 1;
                }
            }
            literal => {
                tokens.push(Token::Literal(literal));
                index += 1;
            }
        }
    }
    tokens
}

fn compatible(one: &Token, other: &Token) -> bool {
    match (one, other) {
        (Token::Literal(left), Token::Literal(right)) => left == right,
        (Token::Literal(left), Token::Class(class)) => class.matches(*left),
        (Token::Class(class), Token::Literal(right)) => class.matches(*right),
        (Token::Class(left), Token::Class(right)) => classes_intersect(left, right),
        (Token::Star | Token::Any, _) | (_, Token::Star | Token::Any) => true,
    }
}

/// Whether the two classes can match one character.
///
/// Exact when neither is negated. A negated class is treated as overlapping
/// every other class, which is the safe answer for a scheduler: a wrong
/// "no conflict" runs two agents on one path.
fn classes_intersect(one: &CharClass, other: &CharClass) -> bool {
    if one.is_negated() || other.is_negated() {
        return true;
    }
    one.ranges().iter().any(|(low, high)| {
        other
            .ranges()
            .iter()
            .any(|(other_low, other_high)| low <= other_high && other_low <= high)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_name_is_not_a_prefix_of_a_sibling_tree() {
        assert!(!overlap(
            &glob("crates/replen-scheduler/**"),
            &glob("crates/replen-scheduler-extra/**")
        ));
        assert!(overlap(
            &glob("crates/replen-scheduler/**"),
            &glob("crates/replen-scheduler/src/lib.rs")
        ));
        assert!(!overlap(&glob("crates/a/**"), &glob("crates/b/**")));
        assert!(overlap(&glob("**/lib.rs"), &glob("crates/a/src/lib.rs")));
        assert!(!overlap(
            &glob("crates/a/src/lib.rs"),
            &glob("crates/a/src/main.rs")
        ));
        assert!(overlap(
            &glob("crates/*/src/lib.rs"),
            &glob("crates/a/src/lib.rs")
        ));
        assert!(!overlap(&glob("crates/a/[bc]/x"), &glob("crates/a/d/x")));
    }

    #[test]
    fn a_class_overlaps_the_literals_it_accepts() {
        // The three corners the plan pins, asked of the overlap relation: the
        // scheduler reads the class through `crate::replen_plan::glob::class_at`, so its
        // answers are the plan's answers about the same spelling.
        assert!(overlap(&glob("crates/a/[z-a]"), &glob("crates/a/m")));
        assert!(overlap(&glob("crates/a/[z-a]"), &glob("crates/a/z")));
        assert!(!overlap(&glob("crates/a/[z-a]"), &glob("crates/a/M")));

        assert!(overlap(&glob("crates/a/[]]"), &glob("crates/a/]")));
        assert!(!overlap(&glob("crates/a/[]]"), &glob("crates/a/b")));

        assert!(overlap(&glob("crates/a/[!c]"), &glob("crates/a/a")));
        assert!(!overlap(&glob("crates/a/[!c]"), &glob("crates/a/c")));
        assert!(overlap(&glob("crates/a/[^c]"), &glob("crates/a/b")));
        assert!(!overlap(&glob("crates/a/[^c]"), &glob("crates/a/c")));
    }

    #[test]
    fn two_classes_overlap_by_their_ranges() {
        // Exact when neither class is negated: the ranges either meet or they
        // do not.
        assert!(overlap(&glob("crates/a/[a-c]"), &glob("crates/a/[b-d]")));
        assert!(!overlap(&glob("crates/a/[a-b]"), &glob("crates/a/[x-z]")));
        // A negated class is conservatively every class, because a wrong "no
        // conflict" runs two agents on one path.
        assert!(overlap(&glob("crates/a/[!a]"), &glob("crates/a/[!b]")));
        assert!(overlap(&glob("crates/a/[!a]"), &glob("crates/a/[a-c]")));
    }

    fn glob(text: &str) -> Glob {
        match Glob::parse(text) {
            Ok(glob) => glob,
            Err(error) => panic!("the fixture `{text}` should parse: {error}"),
        }
    }
}
