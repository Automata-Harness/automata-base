//! The containment contract, checked against an oracle the relation does not
//! control.
//!
//! # Why the oracle changed
//!
//! The previous version of this file decided which pairs to check *with the
//! relation under test*:
//!
//! ```text
//! if a.contains(b) && !b.contains(a) { continue; }
//! ```
//!
//! That skips exactly the pairs that are mislabelled. A relation that reports
//! "strictly narrower" for two patterns governing one set makes the loop
//! `continue`, so the assertion it guards never runs for the class of bug it
//! names, and the test cannot fail. It passed for four review rounds while the
//! bug was live.
//!
//! The oracle here is the **sampled set**: which resources in a corpus a pattern
//! matches, computed with [`Pattern::matches`] alone. Two patterns whose sampled
//! sets are equal are treated as one set, whatever the relation says about them,
//! and the relation is then required to leave them tied.
//!
//! # Why the corpus is generated
//!
//! Sampled equality is only evidence of real equality if the corpus can tell the
//! shapes apart. `exact "a/c"` and `prefix "a/c"` agree on `a/c` and disagree
//! only on `a/c/<something>`, so a corpus without a descendant would make the
//! oracle demand a tie that is wrong. The corpus is therefore closed under two
//! extensions: every path gets a **descendant** and a **sibling**, and a
//! grandchild so that `*` and `**` differ. That is a property of the corpus, and
//! it is why it is built rather than listed.
//!
//! The everything-spellings are roots on purpose - `**`, `**/*`, `**/**`,
//! `src/**/*` - because "two spellings of one set" is the shape that has failed
//! five times.
//!
//! # What this can and cannot catch
//!
//! It **can** catch: a relation that orders two patterns which agree on every
//! resource sampled, including when the ordering comes from a negative answer
//! that was not a proof. It can catch a witness that is not a witness, because
//! every disproof is replayed through the matcher. It can catch a `Yes` that is
//! wrong, because every `Yes` is checked against the sample.
//!
//! It **cannot** catch: a pair that differs only outside the corpus, because
//! sampling cannot see it - a real difference in a resource nobody thought to
//! write is invisible here. It cannot catch a *missed* ordering, two patterns
//! the relation leaves tied when one really is narrower, and it is not meant to:
//! a missed ordering costs precision, and precision is not a security property.
//! It is not a proof of containment; it is an oracle independent of the thing it
//! tests, which is what makes it worth keeping.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

use replen_base::replen_permissions::{Action, Decision, Pattern, Policy, Request, Rule, Scope};

type TestResult = Result<(), Box<dyn Error>>;

/// An absolute root for normalization. It need not exist: `PathResource::normalize`
/// only refuses a *relative* root, and these requests never touch the disk.
const ROOT: &str = "/replen-containment-corpus-root";

/// The paths the corpus is built from. Each one also contributes a descendant,
/// a sibling and a grandchild, so that `exact`, `prefix` and `glob` are all
/// distinguishable on it.
const ROOTS: [&str; 30] = [
    "a",
    "b",
    "x",
    "w",
    "a/b",
    "a/c",
    "a/b/c",
    "a/x",
    "a/x.gen.rs",
    "ab",
    "abc",
    "b/x",
    "src",
    "src/a",
    "src/a/x.rs",
    "src/a/x.gen.rs",
    "src/a/b/c.gen.rs",
    "src/keep",
    "src/keep/a.rs",
    "src/main.rs",
    "src/x",
    "src/x.gen.rs",
    "srcfoo",
    "main.rs",
    "notes.md",
    ".git",
    ".git/config",
    "target/debug/replend",
    "x/x",
    "a//x",
];

/// The corpus, closed under "add a descendant" and "add a sibling".
fn corpus() -> Vec<String> {
    let mut texts: BTreeSet<String> = BTreeSet::new();
    // The two edges of the resource space. `""` is matched by every
    // everything-spelling and by nothing with a literal in it; `/` separates the
    // globs whose `*` will not cross a separator.
    texts.insert(String::new());
    texts.insert("/".to_owned());
    for root in ROOTS {
        texts.insert(root.to_owned());
        texts.insert(format!("{root}/x"));
        texts.insert(format!("{root}/x/y"));
        texts.insert(format!("{root}z"));
    }
    // Texts no root produces, which probe the wildcard grammar itself.
    for extra in ["src/?.rs", "src/**", "src/*", "**", "?", "a?c", "abc"] {
        texts.insert(extra.to_owned());
    }
    texts.into_iter().collect()
}

/// Every shape worth comparing, including all the spellings of "everything".
fn patterns() -> Result<Vec<Pattern>, Box<dyn Error>> {
    let mut patterns = vec![Pattern::Any];
    for text in [
        "a",
        "a/b",
        "a/c",
        "src",
        "src/a",
        "src/main.rs",
        "src/keep",
        "src/keep/a.rs",
        ".git",
        ".git/config",
        "x",
        "ab",
    ] {
        patterns.push(Pattern::exact(text));
        patterns.push(Pattern::prefix(text));
    }
    for glob in [
        "*",
        "**",
        "**/*",
        "**/**",
        "**/*/**",
        "a/*",
        "a/**",
        "a/**/*",
        "a/?",
        "**/*.rs",
        "**/x",
        "**/src/**",
        "src/**",
        "src/*",
        "src/**/*",
        "src/**/*.gen.rs",
        "src/**/x.gen.rs",
        "src/a/**",
        "src/?.rs",
        "src/main.rs",
        "src/keep/**",
        "src/keep/a.rs",
        "src**",
        ".git/**",
        "a**b",
        "?",
        "**/?",
        "**/*.gen.rs",
    ] {
        patterns.push(Pattern::glob(glob)?);
    }
    Ok(patterns)
}

/// Which corpus resources a pattern matches. The oracle: no relation involved.
fn sampled(pattern: &Pattern, resources: &[String]) -> BTreeSet<String> {
    resources
        .iter()
        .filter(|resource| pattern.matches(resource))
        .cloned()
        .collect()
}

/// Whether a corpus entry can be a real request: `""` is not a resource, and an
/// absolute path is normalized against the root and escapes it. Both stay in the
/// corpus because they distinguish the everything-spellings at the edges of the
/// set, and both are skipped where a request is built.
fn request_safe(resource: &str) -> bool {
    !resource.is_empty() && !resource.starts_with('/')
}

/// What a two-rule policy answers for one resource, in one declaration order.
fn decide(
    first: (&Pattern, Decision),
    second: (&Pattern, Decision),
    resource: &str,
) -> Result<Decision, Box<dyn Error>> {
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(Action::FsRead, first.0.clone(), first.1, Scope::Workspace),
            Rule::new(Action::FsRead, second.0.clone(), second.1, Scope::Workspace),
        ],
    )?;
    let request = Request::parse("fs.read", resource, Path::new(ROOT))?;
    Ok(policy
        .resolve(&request)
        .decision()
        .unwrap_or(Decision::Deny))
}

#[test]
fn the_relation_never_claims_what_the_corpus_disproves() -> TestResult {
    // Soundness of both affirmative answers. `Yes` is checked against the
    // sample; `No` is checked by replaying its witness through the matcher.
    let resources = corpus();
    for a in patterns()? {
        for b in patterns()? {
            let verdict = a.contains(&b);
            if verdict.is_yes() {
                let (a_set, b_set) = (sampled(&a, &resources), sampled(&b, &resources));
                assert!(
                    b_set.is_subset(&a_set),
                    "`{}` claims to contain `{}`, but the corpus disagrees: {:?} is outside",
                    a.as_str(),
                    b.as_str(),
                    b_set.difference(&a_set).collect::<Vec<_>>()
                );
            }
            if let Some(witness) = verdict.witness() {
                assert!(
                    b.matches(witness),
                    "`{}` offers `{witness}` as a witness against `{}`, which does not match it",
                    a.as_str(),
                    b.as_str()
                );
                assert!(
                    !a.matches(witness),
                    "`{}` offers `{witness}` as a witness against itself, but it matches",
                    a.as_str()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn patterns_that_agree_on_every_resource_are_tied() -> TestResult {
    // The oracle test, and the one the previous version could not fail: the pair
    // is chosen by comparing *sets*, never by asking the relation whether it
    // ordered them.
    let resources = corpus();
    let patterns = patterns()?;
    let mut equal_pairs = 0_usize;
    for a in &patterns {
        for b in &patterns {
            if sampled(a, &resources) != sampled(b, &resources) {
                continue;
            }
            equal_pairs += 1;

            // 1. The relation must not order them, in either direction. This is
            //    the assertion the old test skipped by construction.
            let forward = a.contains(b);
            let backward = b.contains(a);
            assert!(
                !(forward.is_yes() && backward.is_no()),
                "`{}` and `{}` agree on every sampled resource, yet the relation calls `{}` \
                 strictly narrower: {forward} vs {backward}",
                a.as_str(),
                b.as_str(),
                b.as_str()
            );
            assert!(
                !(backward.is_yes() && forward.is_no()),
                "`{}` and `{}` agree on every sampled resource, yet the relation calls `{}` \
                 strictly narrower: {backward} vs {forward}",
                a.as_str(),
                b.as_str(),
                a.as_str()
            );

            // 2. And the decision must be the meet, in both declaration orders,
            //    for every resource the two share. This is the end-to-end form of
            //    the same requirement.
            for resource in &resources {
                if !(a.matches(resource) && b.matches(resource) && request_safe(resource)) {
                    continue;
                }
                for order in [
                    ((a, Decision::Deny), (b, Decision::Allow)),
                    ((b, Decision::Allow), (a, Decision::Deny)),
                ] {
                    assert_eq!(
                        decide(order.0, order.1, resource)?,
                        Decision::Deny,
                        "`{}` and `{}` are one set, so the deny must answer on `{resource}`",
                        a.as_str(),
                        b.as_str()
                    );
                }
            }
        }
    }
    assert!(
        equal_pairs >= 20,
        "only {equal_pairs} equal-set pairs were compared, which is too few to mean anything"
    );
    Ok(())
}

#[test]
fn a_pattern_whose_set_is_smaller_never_loses_to_a_bigger_one() -> TestResult {
    // The safety property, chosen by the oracle: when the sample says one set is
    // strictly inside another, the wider pattern must never win over the
    // narrower one. Whether the relation actually orders the pair is its own
    // business; what it may never do is order it backwards.
    let resources = corpus();
    let patterns = patterns()?;
    let mut contained_pairs = 0_usize;
    for wide in &patterns {
        for narrow in &patterns {
            let (wide_set, narrow_set) = (sampled(wide, &resources), sampled(narrow, &resources));
            if !(narrow_set.is_subset(&wide_set) && narrow_set != wide_set) {
                continue;
            }
            contained_pairs += 1;
            for resource in &resources {
                if !narrow_set.contains(resource) || !request_safe(resource) {
                    continue;
                }
                // The narrow rule denies, the wide one allows. A denial is the
                // answer whether the pair is ordered (narrow wins) or tied (the
                // meet wins). An allow would mean the wider rule won.
                assert_eq!(
                    decide((wide, Decision::Allow), (narrow, Decision::Deny), resource)?,
                    Decision::Deny,
                    "`{}` is wider than `{}`, yet the allow answered on `{resource}`",
                    wide.as_str(),
                    narrow.as_str()
                );
            }
        }
    }
    assert!(
        contained_pairs >= 50,
        "only {contained_pairs} contained pairs were compared, which is too few to mean anything"
    );
    Ok(())
}

#[test]
fn incomparable_patterns_meet_rather_than_ordering() -> TestResult {
    // Neither sample contains the other: each has a resource the other lacks, so
    // no ordering between them can be justified and the meet must answer.
    let resources = corpus();
    let generated = Pattern::glob("src/**/*.gen.rs")?;
    let under_a = Pattern::glob("src/a/**")?;
    let (left, right) = (
        sampled(&generated, &resources),
        sampled(&under_a, &resources),
    );
    assert!(
        !left.is_subset(&right),
        "the corpus must separate the two sets"
    );
    assert!(
        !right.is_subset(&left),
        "the corpus must separate the two sets"
    );

    for (first, second) in [(&generated, &under_a), (&under_a, &generated)] {
        assert_eq!(
            decide(
                (first, Decision::Deny),
                (second, Decision::Allow),
                "src/a/x.gen.rs"
            )?,
            Decision::Deny,
            "an incomparable pair is met, not ordered: `{}` vs `{}`",
            first.as_str(),
            second.as_str()
        );
    }
    Ok(())
}

#[test]
fn a_symmetrically_equal_pair_is_recognised() -> TestResult {
    // The shapes that ranked apart in review, and the ones the relation can
    // prove equal.
    let same = [
        (Pattern::Any, Pattern::glob("**")?),
        (Pattern::exact("a/b"), Pattern::glob("a/b")?),
        (Pattern::glob("src/**")?, Pattern::glob("src/**")?),
    ];
    for (left, right) in same {
        assert!(
            left.governs_same_set(&right),
            "`{}` and `{}` govern the same set",
            left.as_str(),
            right.as_str()
        );
    }

    // And the pair that is *not* equal, which an earlier brief listed as if it
    // were: a prefix also matches the bare prefix, the glob over its subtree
    // does not.
    let prefix = Pattern::prefix("a");
    let subtree = Pattern::glob("a/**")?;
    assert!(prefix.contains(&subtree).is_yes());
    assert!(!subtree.contains(&prefix).is_yes());
    assert!(!prefix.governs_same_set(&subtree));
    Ok(())
}

#[test]
fn a_nested_everything_suffix_does_not_grant_power() -> TestResult {
    // The fourth example from the review. `a/**/*` is `a/` followed by `**/*`,
    // and `**/*` matches every text, so the two govern one set - but again the
    // relation cannot prove the reverse direction, and the old negation read
    // that silence as a strict containment.
    let outer = Pattern::glob("a/**")?;
    let nested = Pattern::glob("a/**/*")?;
    let resources = corpus();
    assert_eq!(
        sampled(&outer, &resources),
        sampled(&nested, &resources),
        "`a/**` and `a/**/*` must agree on every sampled resource"
    );
    for resource in ["a/x", "a/x/y", "a/x.gen.rs", "a/b/c"] {
        for order in [
            ((&nested, Decision::Allow), (&outer, Decision::Deny)),
            ((&outer, Decision::Deny), (&nested, Decision::Allow)),
        ] {
            assert_eq!(
                decide(order.0, order.1, resource)?,
                Decision::Deny,
                "`allow a/**/*` beside `deny a/**` must deny on `{resource}`"
            );
        }
    }
    Ok(())
}

#[test]
fn the_everything_spellings_are_one_set_end_to_end() -> TestResult {
    // The fifth review's example, at the level a policy author writes it.
    // `**/*` matches every resource text, so it is the same set as `any`; the
    // relation cannot prove that, so it must leave the pair tied and the deny
    // must answer. Both declaration orders, and the other spellings too.
    let resources = corpus();
    let spellings = [
        Pattern::glob("**")?,
        Pattern::glob("**/*")?,
        Pattern::glob("**/**")?,
        Pattern::Any,
    ];
    let everything = sampled(&Pattern::Any, &resources);
    for spelling in &spellings {
        assert_eq!(
            sampled(spelling, &resources),
            everything,
            "`{}` must match every sampled resource",
            spelling.as_str()
        );
        for resource in &resources {
            if !request_safe(resource) {
                continue;
            }
            assert_eq!(
                decide(
                    (spelling, Decision::Allow),
                    (&Pattern::Any, Decision::Deny),
                    resource
                )?,
                Decision::Deny,
                "`allow {}` beside `deny any` must deny on `{resource}`",
                spelling.as_str()
            );
            assert_eq!(
                decide(
                    (&Pattern::Any, Decision::Deny),
                    (spelling, Decision::Allow),
                    resource
                )?,
                Decision::Deny,
                "the same pair, declared the other way round, must deny on `{resource}`"
            );
        }
    }
    Ok(())
}
