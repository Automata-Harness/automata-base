//! The scope matcher's acceptance table.
//!
//! A6.11d ran this table through `replen-graph::scope::matches` and
//! `replen-scheduler::glob::matches` as a differential, because the two crates
//! could not share one implementation. A6.11e moved the matcher into `replen-plan`
//! and both callers now call `replen_base::replen_plan::matches`, so the table is no longer a
//! comparison: it is the acceptance set. Every case keeps the answer it had.
//!
//! The table names the classes the matcher claims: a literal, `*`, `?`, `**`
//! inside a segment and as a whole segment, plain and negated classes, a
//! leading `./`, a trailing slash, case, and a malformed class.

use replen_base::replen_plan::matches;

/// `(pattern, path, answer)` for the one matcher.
const CASES: &[(&str, &str, bool)] = &[
    // A literal is anchored at both ends.
    ("crates/a/src/lib.rs", "crates/a/src/lib.rs", true),
    ("crates/a/src/lib.rs", "crates/a/src/main.rs", false),
    ("crates/a/src/lib.rs", "crates/a/src/lib.rs/b", false),
    // `**` is a whole segment and matches zero or more of them.
    ("crates/a/**", "crates/a", true),
    ("crates/a/**", "crates/a/src/lib.rs", true),
    ("crates/a/**", "crates/ab/src/lib.rs", false),
    ("**/lib.rs", "crates/a/src/lib.rs", true),
    ("**/lib.rs", "lib.rs", true),
    ("crates/**/lib.rs", "crates/a/src/lib.rs", true),
    ("crates/**/lib.rs", "crates/lib.rs", true),
    ("crates/**/lib.rs", "crates/a/src/main.rs", false),
    ("a/**/b", "a/b", true),
    ("a/**/b", "a/x/y/b", true),
    ("a/**/b", "a/x/y/c", false),
    // Two stars inside one segment are two stars, not a separator-crossing `**`.
    ("a/**b", "a/xxb", true),
    ("a/**b", "a/x/b", false),
    // `?` is exactly one character and never a `/`.
    ("a/?", "a/b", true),
    ("a/?", "a/bc", false),
    ("a/?", "a/b/c", false),
    (
        "crates/replen-?raph/**",
        "crates/replen-graph/src/lib.rs",
        true,
    ),
    // `*` is any run inside one segment, including none.
    (
        "crates/*/src/lib.rs",
        "crates/replen-graph/src/lib.rs",
        true,
    ),
    (
        "crates/*/src/lib.rs",
        "crates/replen-graph/src/api.rs",
        false,
    ),
    ("crates/*/src/lib.rs", "crates/a/b/src/lib.rs", false),
    // Classes, ranges and negation.
    ("crates/[ab]/lib.rs", "crates/a/lib.rs", true),
    ("crates/[ab]/lib.rs", "crates/c/lib.rs", false),
    ("crates/[a-c]/lib.rs", "crates/b/lib.rs", true),
    ("crates/[!c]/lib.rs", "crates/a/lib.rs", true),
    ("crates/[!c]/lib.rs", "crates/c/lib.rs", false),
    ("crates/[^c]/lib.rs", "crates/a/lib.rs", true),
    ("crates/[^c]/lib.rs", "crates/c/lib.rs", false),
    // A leading `./` is a segment, not a prefix the matcher strips.
    ("./crates/a/**", "crates/a/src/lib.rs", false),
    ("crates/a/**", "./crates/a/src/lib.rs", false),
    ("./crates/a/**", "./crates/a/src/lib.rs", true),
    // A trailing slash is an empty final segment.
    ("crates/a/", "crates/a", false),
    ("crates/a/", "crates/a/", true),
    ("crates/a/**", "crates/a/", true),
    ("crates/a/*", "crates/a/", true),
    // Matching is case-sensitive.
    ("crates/A/**", "crates/a/src/lib.rs", false),
    ("crates/A/**", "crates/A/src/lib.rs", true),
    ("crates/[A-Z]/lib.rs", "crates/m/lib.rs", false),
    // A class whose `]` is missing is a literal `[`, as in a shell.
    ("crates/[ab/lib.rs", "crates/[ab/lib.rs", true),
    ("crates/[ab/lib.rs", "crates/a/lib.rs", false),
];

#[test]
fn the_scope_matcher_answers_the_acceptance_table() {
    // A6.11d's table is the acceptance set, so its size is part of the proof:
    // a case removed to make a change pass is a case that stopped being asked.
    assert_eq!(CASES.len(), 42);
    for &(pattern, path, expected) in CASES {
        let answer = matches(pattern, path);
        assert_eq!(
            answer, expected,
            "the matcher answered {answer} on pattern {pattern:?} and path {path:?}"
        );
    }
}
