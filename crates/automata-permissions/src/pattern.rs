//! Patterns, and the containment relation that decides between them.
//!
//! A rule names a set of resources. One rule beats another only when the set it
//! governs is a **strict subset** of the other's: then the smaller set is the
//! more specific rule and it answers. Every other pair - same set, incomparable,
//! or undecided - is a tie, and a tie falls to the meet, `deny` > `ask` >
//! `allow`.
//!
//! # Why there is no ranking here
//!
//! Four versions of this module ranked patterns by the text that spells them,
//! and each found a new axis to be wrong on:
//!
//! | Axis | The inversion it caused |
//! |---|---|
//! | shape: exact, prefix, glob, any | `allow prefix "src"` beat `deny glob "src/**"`, though the prefix governs more |
//! | wildcard count | `allow glob "src/**"` beat `deny glob "src/**/*.gen.rs"`, though the tree governs more |
//! | class: `Nested` above `Any` | `allow glob "**"` beat `deny Pattern::any()`, though they govern the same set |
//! | a negated conservative bool | `allow glob "**/*"` beat `deny Pattern::any()`, though they govern the same set |
//!
//! The first three were a total order invented over a partial one. The fourth
//! was subtler and is the subject of the next section: the order was gone, but
//! the relation was still one-sided, and a one-sided relation read negatively
//! grants power on ignorance.
//!
//! # Three answers, and why the third one exists
//!
//! [`Pattern::contains`] returns a [`Containment`], not a `bool`:
//!
//! | Answer | Meaning |
//! |---|---|
//! | `Yes` | proven: every resource `other` governs, `self` governs too |
//! | `No { witness }` | proven, and the proof is exhibited: `witness` is governed by `other` and not by `self` |
//! | `Unknown` | neither proven |
//!
//! Domination requires `Yes` in one direction and `No` in the other.
//! [`Containment::Unknown`] is a tie on **both** sides, so the meet decides -
//! and that is why an incomplete relation costs precision and never power.
//!
//! That last sentence was false in the previous version of this module, and the
//! reason is worth keeping in the source. `contains` returned a `bool`; `false`
//! meant both "not contained" and "cannot decide"; and domination tested
//! `wide.contains(narrow) && !narrow.contains(wide)`. The negation turned
//! "cannot decide" into "strictly narrower", which is a proof of power from an
//! absence of knowledge. `Pattern::glob("**/*")` governs every resource text,
//! so it is the same set as [`Pattern::Any`] - but the structural rules cannot
//! see that, and the second conjunct read their silence as a strict subset.
//! Two spellings of one set then gave opposite answers depending on which was
//! written as a glob.
//!
//! The fix is not to decide more cases. It is to make `No` mean *proven*, with a
//! witness, and to treat `Unknown` as a tie. A negative answer that grants power
//! must be a proof, and a proof needs an exhibit.
//!
//! # How each answer is produced
//!
//! `Yes` comes from the structural rules, which the reviewer's exhaustive search
//! validated as sound over 47 patterns and 5471 resource texts. A glob's match
//! always begins with its literal stem, and `head + "**"` matches every string
//! beginning with `head`, so "stem starts with head" really does mean "every
//! match is matched".
//!
//! `No` comes from one helper, `Pattern::no_if_witness`, which checks the
//! candidate with [`Pattern::matches`] before returning it. So the invariant is
//! structural rather than argued, in two halves: inside this crate there is no
//! code path that reports a strict containment it has not exhibited, and outside
//! it the variant cannot be built at all, because [`Containment::No`] is
//! `#[non_exhaustive]` and a struct literal naming its field is refused. A
//! dependent crate can read a disproof and cannot manufacture one.
//!
//! Candidates come from three places, cheapest and most reliable first:
//!
//! 1. **An `Exact` other.** `Exact(s)` governs exactly one resource, so `s` is
//!    the witness whenever `self` does not match it. This case is complete.
//! 2. **A structural witness.** A `Prefix(p)` other is not contained by an
//!    `Exact` unless they name the same resource, and `p` itself is the
//!    witness; a `Prefix(q)` other whose `q` is not under `p/` witnesses itself
//!    against `Prefix(p)`.
//! 3. **A probe.** The other pattern is instantiated - its wildcards filled with
//!    one character, which any glob always matches - and the result extended by
//!    a few suffixes. This is a guess, which is exactly why the helper re-checks
//!    it: a guess that misses costs precision, never soundness.
//!
//! # Where the answer is decided
//!
//! Inside one scope, by containment. Between scopes, always by the meet
//! ([`Decision::meet`](crate::Decision::meet)), because `ADR-0003` rule 1 says
//! the effective decision is the most restrictive of every applicable scope -
//! and a narrower scope may only restrict, so the composition cannot lean on
//! containment at all.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::error::PermissionError;

/// What [`Pattern::contains`] proved.
///
/// `No` carries the witness because a witness is the proof: a resource the other
/// pattern governs and this one does not. The variant is `#[non_exhaustive]`, so
/// a struct literal naming its field does not compile outside this crate - the
/// value that means "proven" cannot be built without a proof. Inside the crate
/// it is constructed in exactly one place, `Pattern::no_if_witness`, which
/// checks the candidate with [`Pattern::matches`] before returning it.
///
/// Reading is still open: [`Containment::is_no`] and [`Containment::witness`]
/// are how a caller inspects a disproof, and neither needs the field.
///
/// The attribute rather than a private field, because a private field would have
/// to be moved into an accessor-only struct and change the shape of a public
/// type to buy the same guarantee.
///
/// ```compile_fail,E0639
/// use automata_permissions::Containment;
///
/// // A disproof cannot be fabricated from outside the crate. This is the line
/// // the fifth review found: `No`'s field is public, so without the attribute
/// // any dependent crate could build a "proven" value with no proof behind it.
/// let fake = Containment::No {
///     witness: "fabricated".to_owned(),
/// };
/// # let _ = fake;
/// ```
///
/// ```
/// use automata_permissions::{Containment, Pattern};
///
/// // What a caller can do: read a real disproof.
/// let verdict = Pattern::prefix("src").contains(&Pattern::exact("srcfoo"));
/// assert!(verdict.is_no());
/// assert_eq!(verdict.witness(), Some("srcfoo"));
/// assert_eq!(Containment::Yes.is_no(), false);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Containment {
    /// Proven: every resource `other` governs, `self` governs too.
    Yes,
    /// Proven, with a witness: `witness` is governed by `other` and not by
    /// `self`.
    ///
    /// `#[non_exhaustive]` on the variant is what makes the witness a proof: it
    /// blocks the struct literal outside this crate, so the only way to hold a
    /// `No` is to have been given one by [`Pattern::contains`].
    #[non_exhaustive]
    No {
        /// A resource in `other` and not in `self`.
        witness: String,
    },
    /// Neither proven. It is a tie, so the meet decides.
    Unknown,
}

impl Containment {
    /// Whether containment is proven.
    #[must_use]
    pub fn is_yes(&self) -> bool {
        matches!(self, Containment::Yes)
    }

    /// Whether a strict containment is disproven, with a witness.
    #[must_use]
    pub fn is_no(&self) -> bool {
        matches!(self, Containment::No { .. })
    }

    /// The witness that disproves containment, when there is one.
    #[must_use]
    pub fn witness(&self) -> Option<&str> {
        match self {
            Containment::No { witness } => Some(witness),
            Containment::Yes | Containment::Unknown => None,
        }
    }

    /// The word an explanation uses.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Containment::Yes => "yes",
            Containment::No { .. } => "no",
            Containment::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Containment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Containment::No { witness } => write!(f, "no (witness `{witness}`)"),
            other => f.write_str(other.as_str()),
        }
    }
}

/// How a pattern is spelled, for the wording of an explanation.
///
/// This is a description, not a rank. Two patterns of different shapes can
/// govern the same set (`any` and `**`, `exact "a"` and `glob "a"`), and two of
/// the same shape can be incomparable. Nothing compares `Shape` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// Names exactly one resource.
    Exact,
    /// Names a resource and everything under it.
    Prefix,
    /// Names a set by wildcards.
    Glob,
    /// Names everything.
    Any,
}

impl Shape {
    /// The word an explanation uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Shape::Exact => "exact",
            Shape::Prefix => "prefix",
            Shape::Glob => "glob",
            Shape::Any => "any",
        }
    }
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The set of resources a rule governs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    /// Exactly one resource.
    Exact(String),
    /// One resource and everything under it. `src` matches `src`, `src/a` and
    /// `src/a/b`, but never `srcfoo`.
    Prefix(String),
    /// A glob: `*` is any run of characters except `/`, `**` is any run
    /// including `/`, `?` is one character that is not `/`.
    Glob(String),
    /// Every resource of the action's kind.
    Any,
}

impl Pattern {
    /// An exact pattern.
    #[must_use]
    pub fn exact(text: &str) -> Pattern {
        Pattern::Exact(text.to_owned())
    }

    /// A prefix pattern. A trailing `/` is removed so `src/` and `src` mean the
    /// same thing.
    ///
    /// A prefix that trims to nothing governs every resource, so it is
    /// [`Pattern::Any`] rather than a `Prefix` with an empty text: an empty
    /// prefix would be a second spelling of "everything", and two spellings of
    /// one set is the shape of bug this module exists to remove.
    #[must_use]
    pub fn prefix(text: &str) -> Pattern {
        let trimmed = text.trim_end_matches('/');
        if trimmed.is_empty() {
            return Pattern::Any;
        }
        Pattern::Prefix(trimmed.to_owned())
    }

    /// A glob pattern. An empty pattern or one with a NUL is refused: an empty
    /// glob matches only the empty resource, which is a rule nobody means.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedGlob`] when `text` is empty or
    /// contains a NUL byte.
    pub fn glob(text: &str) -> Result<Pattern, PermissionError> {
        if text.is_empty() {
            return Err(PermissionError::MalformedGlob {
                pattern: text.to_owned(),
                message: "it is empty",
            });
        }
        if text.contains('\0') {
            return Err(PermissionError::MalformedGlob {
                pattern: text.to_owned(),
                message: "it contains a NUL byte",
            });
        }
        Ok(Pattern::Glob(text.to_owned()))
    }

    /// Every resource of the kind.
    #[must_use]
    pub fn any() -> Pattern {
        Pattern::Any
    }

    /// How this pattern is spelled. Descriptive only: see [`Shape`].
    #[must_use]
    pub fn shape(&self) -> Shape {
        match self {
            Pattern::Exact(_) => Shape::Exact,
            Pattern::Prefix(text) if text.is_empty() => Shape::Any,
            Pattern::Prefix(_) => Shape::Prefix,
            Pattern::Glob(_) => Shape::Glob,
            Pattern::Any => Shape::Any,
        }
    }

    /// Whether the pattern governs `text`, which is a resource's
    /// [`match_text`](crate::Resource::match_text).
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        match self {
            Pattern::Exact(pattern) => pattern == text,
            Pattern::Prefix(prefix) => {
                if prefix.is_empty() {
                    return true;
                }
                text == prefix
                    || text
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
            Pattern::Glob(pattern) => {
                let pattern: Vec<char> = pattern.chars().collect();
                let text: Vec<char> = text.chars().collect();
                glob_at(&pattern, &text)
            }
            Pattern::Any => true,
        }
    }

    /// Whether every resource `other` governs is governed by `self`, as a
    /// three-valued answer.
    ///
    /// See the module documentation for what each answer means and why `No` has
    /// to carry a witness. The short version: only `Yes` against `No` orders two
    /// rules, and everything else is a tie, so an incomplete answer is safe by
    /// construction rather than by argument.
    #[must_use]
    pub fn contains(&self, other: &Pattern) -> Containment {
        // The same text governs the same set, whatever the shape.
        if self == other {
            return Containment::Yes;
        }
        // An `Exact` other is decided by the matcher, which is the definition of
        // "governs". This case is complete: either `self` matches the one
        // resource, or that resource is the witness.
        if let Pattern::Exact(text) = other {
            if self.matches(text) {
                return Containment::Yes;
            }
            return self
                .no_if_witness(other, text)
                .unwrap_or(Containment::Unknown);
        }
        if self.proven_yes(other) {
            return Containment::Yes;
        }
        for candidate in witness_candidates(other) {
            if let Some(disproof) = self.no_if_witness(other, &candidate) {
                return disproof;
            }
        }
        Containment::Unknown
    }

    /// Whether the two patterns are *proven* to govern exactly the same
    /// resources.
    ///
    /// True only when containment is proven in both directions. A pair the
    /// relation cannot decide is not reported as the same set, because claiming
    /// equality would be a claim the code cannot back; the pair is still a tie,
    /// which is what resolution cares about.
    #[must_use]
    pub fn governs_same_set(&self, other: &Pattern) -> bool {
        self.contains(other).is_yes() && other.contains(self).is_yes()
    }

    /// The pattern as written, for an explanation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Pattern::Exact(text) | Pattern::Prefix(text) | Pattern::Glob(text) => text,
            Pattern::Any => "*",
        }
    }

    /// `No { witness }` when `candidate` really is one, `None` otherwise.
    ///
    /// This is the only place in the crate that builds [`Containment::No`], and
    /// it checks the candidate with [`Pattern::matches`] first. That is what
    /// makes "`No` implies an exhibited witness" a structural fact instead of a
    /// claim in a comment: a candidate that is not a witness produces `None`, so
    /// the caller falls through to the next candidate or to
    /// [`Containment::Unknown`].
    fn no_if_witness(&self, other: &Pattern, candidate: &str) -> Option<Containment> {
        if other.matches(candidate) && !self.matches(candidate) {
            Some(Containment::No {
                witness: candidate.to_owned(),
            })
        } else {
            None
        }
    }

    /// The structural cases where containment is provable without a witness.
    ///
    /// Every arm is sound for the same reason: a glob's match always begins with
    /// its literal stem, and `head + "**"` matches every string beginning with
    /// `head`. Nothing here may answer `true` on a guess, because a `Yes` is
    /// used affirmatively - it lets a rule be dominated.
    fn proven_yes(&self, other: &Pattern) -> bool {
        match self {
            Pattern::Any => true,
            // A hand-built empty prefix matches everything; the constructor
            // normalizes it to `Any`, but this arm keeps the relation honest for
            // a `Prefix` that arrived from a deserialized event.
            Pattern::Prefix(prefix) if prefix.is_empty() => true,
            Pattern::Exact(text) => match other {
                // A glob with no wildcard governs exactly one resource, so it is
                // the same set as the exact pattern naming it.
                Pattern::Glob(glob) => is_literal(glob) && glob == text,
                _ => false,
            },
            Pattern::Prefix(prefix) => match other {
                Pattern::Prefix(inner) => inner.starts_with(&under(prefix)),
                Pattern::Glob(glob) => literal_stem(glob).starts_with(&under(prefix)),
                Pattern::Any | Pattern::Exact(_) => false,
            },
            Pattern::Glob(glob) => literal_head(glob).is_some_and(|head| match other {
                Pattern::Any => head.is_empty(),
                Pattern::Prefix(inner) => inner.starts_with(head),
                Pattern::Glob(inner) => literal_stem(inner).starts_with(head),
                Pattern::Exact(_) => false,
            }),
        }
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `text` followed by the separator, for a "is this under that" test.
fn under(text: &str) -> String {
    let mut prefix = String::with_capacity(text.len() + 1);
    prefix.push_str(text);
    prefix.push('/');
    prefix
}

/// Whether a glob has no wildcard, and so governs exactly one resource.
fn is_literal(glob: &str) -> bool {
    !glob.contains('*') && !glob.contains('?')
}

/// The characters of `glob` before its first wildcard. Every match of the glob
/// begins with these, which is what makes the containment rules sound.
fn literal_stem(glob: &str) -> &str {
    glob.find(['*', '?']).map_or(glob, |index| &glob[..index])
}

/// The literal part before a trailing `**`, when the glob ends in one.
///
/// `Some("")` for `**` itself, which matches everything; `Some("src/")` for
/// `src/**`; `None` for a glob that does not end in `**` or whose head carries a
/// wildcard, because then the head is not a fixed prefix and nothing can be
/// concluded from it.
fn literal_head(glob: &str) -> Option<&str> {
    let head = glob.strip_suffix("**")?;
    if head.contains('*') || head.contains('?') {
        return None;
    }
    Some(head)
}

/// Fill every wildcard in `glob` with `filler`, one character each.
///
/// The result is always matched by `glob`: `?` matches one character, `*` matches
/// a run of one non-separator character, and `**` matches one character. So this
/// produces a resource *inside* the glob's set, which is what a witness has to
/// be. A test asserts that over the whole corpus, because a wrong filler would
/// quietly make every witness attempt fail instead of being unsound.
fn instantiate_glob(glob: &str, filler: char) -> String {
    let mut out = String::with_capacity(glob.len());
    let mut characters = glob.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '*' => {
                // A run of stars is one wildcard, and one filler satisfies it.
                while characters.peek() == Some(&'*') {
                    characters.next();
                }
                out.push(filler);
            }
            '?' => out.push(filler),
            literal => out.push(literal),
        }
    }
    out
}

/// The literal stem of `other`, or its text, or the empty string for `Any`.
fn stem_of(other: &Pattern) -> &str {
    match other {
        Pattern::Exact(text) | Pattern::Prefix(text) => text,
        Pattern::Glob(glob) => literal_stem(glob),
        Pattern::Any => "",
    }
}

/// Candidates to try as a witness that `other` is not contained in `self`.
///
/// Derived from `other`, because a witness has to be *in* `other`'s set. The
/// order is cheapest-and-most-reliable first: an instantiation of the glob (which
/// the glob always matches), then the stem extended by the suffixes a resource
/// under it takes, then a few fixed probes. Every candidate is re-checked before
/// it is used, so a candidate that misses is only a lost opportunity.
fn witness_candidates(other: &Pattern) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Pattern::Glob(glob) = other {
        for filler in ['w', 'v'] {
            candidates.push(instantiate_glob(glob, filler));
        }
    }
    let stem = stem_of(other);
    for suffix in ["", "/x", "/x.gen.rs", "x", "x.gen.rs", "/w", "/b/x.gen.rs"] {
        candidates.push(format!("{stem}{suffix}"));
    }
    for probe in [
        "", "/", "a", "b", "x", "w", "a/b", "a/x", "notes.md", "src/x",
    ] {
        candidates.push(probe.to_owned());
    }
    candidates
}

fn glob_at(pattern: &[char], text: &[char]) -> bool {
    let Some(&first) = pattern.first() else {
        return text.is_empty();
    };
    match first {
        '*' if pattern.get(1) == Some(&'*') => {
            let mut start = 0;
            while pattern.get(start) == Some(&'*') {
                start += 1;
            }
            let rest = &pattern[start..];
            if rest.is_empty() {
                return true;
            }
            if (0..=text.len()).any(|offset| glob_at(rest, &text[offset..])) {
                return true;
            }
            // `**/` also matches zero directories, so `**/*.rs` matches
            // `main.rs` as well as `a/b/main.rs`.
            rest.first() == Some(&'/') && glob_at(&rest[1..], text)
        }
        '*' => {
            let rest = &pattern[1..];
            let mut offset = 0;
            loop {
                if glob_at(rest, &text[offset..]) {
                    return true;
                }
                if offset >= text.len() || text[offset] == '/' {
                    return false;
                }
                offset += 1;
            }
        }
        '?' => !text.is_empty() && text[0] != '/' && glob_at(&pattern[1..], &text[1..]),
        literal => !text.is_empty() && text[0] == literal && glob_at(&pattern[1..], &text[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_exact_pattern_matches_only_itself() {
        let pattern = Pattern::exact(".git/config");
        assert!(pattern.matches(".git/config"));
        assert!(!pattern.matches(".git/config.bak"));
        assert!(!pattern.matches(".git"));
    }

    #[test]
    fn a_prefix_pattern_matches_itself_and_its_children_only() {
        let pattern = Pattern::prefix("src");
        assert!(pattern.matches("src"));
        assert!(pattern.matches("src/main.rs"));
        assert!(pattern.matches("src/a/b.rs"));
        assert!(!pattern.matches("srcfoo"));
        assert!(!pattern.matches("other/src"));
        assert_eq!(Pattern::prefix("src/"), Pattern::Prefix("src".to_owned()));
    }

    #[test]
    fn a_single_star_does_not_cross_a_separator() -> TestResult {
        let pattern = Pattern::glob("src/*.rs")?;
        assert!(pattern.matches("src/main.rs"));
        assert!(!pattern.matches("src/a/main.rs"));
        assert!(!pattern.matches("src/main.txt"));
        Ok(())
    }

    #[test]
    fn a_double_star_crosses_a_separator() -> TestResult {
        let pattern = Pattern::glob("src/**")?;
        assert!(pattern.matches("src/main.rs"));
        assert!(pattern.matches("src/a/b/main.rs"));
        assert!(!pattern.matches("other/main.rs"));
        let any_tail = Pattern::glob("**/*.rs")?;
        assert!(any_tail.matches("main.rs"));
        assert!(any_tail.matches("a/b/main.rs"));
        Ok(())
    }

    #[test]
    fn a_question_mark_is_one_character_and_not_a_separator() -> TestResult {
        let pattern = Pattern::glob("a?c")?;
        assert!(pattern.matches("abc"));
        assert!(!pattern.matches("ac"));
        assert!(!pattern.matches("a/c"));
        Ok(())
    }

    #[test]
    fn the_any_pattern_matches_everything_including_the_root() {
        assert!(Pattern::Any.matches(""));
        assert!(Pattern::Any.matches("anything/at/all"));
    }

    #[test]
    fn the_two_spellings_of_everything_govern_the_same_set() -> TestResult {
        // The third axis that failed at review: `Nested` outranked `Any`, so
        // `allow glob "**"` beat `deny Pattern::any()`. They are one set.
        let everything = Pattern::glob("**")?;
        assert!(Pattern::Any.contains(&everything).is_yes());
        assert!(everything.contains(&Pattern::Any).is_yes());
        assert!(Pattern::Any.governs_same_set(&everything));
        Ok(())
    }

    #[test]
    fn a_glob_that_matches_everything_is_not_proven_wider_than_any() -> TestResult {
        // The fifth review's hole. `**/*` governs every resource text, so it is
        // one set with `any` - but the structural rules cannot see that, and
        // the answer must therefore be `Unknown`, not a disproof.
        for spelling in ["**/*", "**/**"] {
            let glob = Pattern::glob(spelling)?;
            assert!(
                !glob.contains(&Pattern::Any).is_no(),
                "`{spelling}` must not be *disproven* to contain everything: {}",
                glob.contains(&Pattern::Any)
            );
            // Whatever the two answers are, they cannot order the pair.
            let narrow = Pattern::Any.contains(&glob).is_yes();
            let wide = glob.contains(&Pattern::Any).is_no();
            assert!(
                !(narrow && wide),
                "`{spelling}` must not dominate `any`, which is how the hole opened"
            );
        }

        // And the other side of the same coin: a glob that really does not
        // match everything is disproven, with a witness. This is what keeps the
        // relation from answering `Unknown` everywhere and calling it safety.
        let segments = Pattern::glob("*/*/*")?;
        let verdict = segments.contains(&Pattern::Any);
        assert!(
            verdict.is_no(),
            "`*/*/*` needs two separators, so it is not everything: {verdict}"
        );
        assert!(
            !segments.matches(verdict.witness().unwrap_or("")),
            "the witness must be outside the glob"
        );
        Ok(())
    }

    #[test]
    fn a_literal_glob_is_the_same_set_as_an_exact_pattern() -> TestResult {
        let exact = Pattern::exact("a/b");
        let glob = Pattern::glob("a/b")?;
        assert!(exact.contains(&glob).is_yes());
        assert!(glob.contains(&exact).is_yes());
        assert!(exact.governs_same_set(&glob));
        // But not the other way: a glob that names two resources is not one.
        let wide = Pattern::glob("a/?")?;
        assert!(
            exact.contains(&wide).is_no(),
            "`a/?` matches more than `a/b`: {}",
            exact.contains(&wide)
        );
        assert!(wide.contains(&exact).is_yes());
        Ok(())
    }

    #[test]
    fn a_prefix_strictly_contains_the_glob_over_its_own_subtree() -> TestResult {
        // `prefix "src"` governs `src` and everything under it; `glob "src/**"`
        // governs only what is under it. So the glob is the narrower set - and
        // the pair is *not* equal, which is why the first of them can lose.
        let prefix = Pattern::prefix("src");
        let glob = Pattern::glob("src/**")?;
        assert!(prefix.contains(&glob).is_yes());
        assert!(
            glob.contains(&prefix).is_no(),
            "the glob does not match bare `src`: {}",
            glob.contains(&prefix)
        );
        assert!(!prefix.governs_same_set(&glob));
        assert!(prefix.matches("src"));
        assert!(!glob.matches("src"));
        Ok(())
    }

    #[test]
    fn a_tree_contains_a_glob_under_it_but_not_across_it() -> TestResult {
        let tree = Pattern::glob("src/**")?;
        let inside = Pattern::glob("src/**/*.gen.rs")?;
        assert!(
            tree.contains(&inside).is_yes(),
            "every match of the second is under src/"
        );

        // Neither contains the other: each matches something the other does not,
        // so each direction must be a disproof with a witness - or undecided.
        let left = Pattern::glob("src/**/*.gen.rs")?;
        let right = Pattern::glob("src/a/**")?;
        assert!(!left.contains(&right).is_yes());
        assert!(!right.contains(&left).is_yes());
        assert!(left.matches("src/b/x.gen.rs"));
        assert!(right.matches("src/a/x.rs"));
        Ok(())
    }

    #[test]
    fn a_glob_headed_by_a_wildcard_contains_nothing_by_stem() -> TestResult {
        // `**/*.rs` can match outside any tree, so it is incomparable with one.
        let tail = Pattern::glob("**/*.rs")?;
        let tree = Pattern::glob("src/**")?;
        assert!(!tail.contains(&tree).is_yes());
        assert!(!tree.contains(&tail).is_yes());
        assert!(tail.matches("main.rs"));
        assert!(!tree.matches("main.rs"));
        Ok(())
    }

    #[test]
    fn a_shorter_prefix_contains_a_longer_one() -> TestResult {
        let short = Pattern::prefix("src");
        let long = Pattern::prefix("src/main");
        assert!(short.contains(&long).is_yes());
        assert!(long.contains(&short).is_no());
        Ok(())
    }

    #[test]
    fn a_prefix_does_not_contain_a_sibling_with_a_shared_stem() -> TestResult {
        // `srcfoo` starts with `src` but is not under it.
        let prefix = Pattern::prefix("src");
        let sibling = Pattern::prefix("srcfoo");
        assert!(prefix.contains(&sibling).is_no());
        assert!(sibling.contains(&prefix).is_no());
        assert!(sibling.matches("srcfoo/x"));
        assert!(!prefix.matches("srcfoo/x"));
        Ok(())
    }

    #[test]
    fn every_disproof_exhibits_a_real_witness() -> TestResult {
        // The soundness of `No`, checked rather than argued: whenever the
        // relation says `No`, the witness it names really is governed by the
        // other pattern and really is not governed by this one.
        let corpus = corpus()?;
        let mut disproofs = 0_usize;
        for left in &corpus {
            for right in &corpus {
                let verdict = left.contains(right);
                if let Some(witness) = verdict.witness() {
                    disproofs += 1;
                    assert!(
                        right.matches(witness),
                        "`{}` claims `{}` is a witness against it, but `{}` does not match it",
                        left.as_str(),
                        witness,
                        right.as_str()
                    );
                    assert!(
                        !left.matches(witness),
                        "`{}` claims `{}` is a witness against it, but it matches it",
                        left.as_str(),
                        witness
                    );
                }
                assert_eq!(verdict.is_no(), verdict.witness().is_some());
            }
        }
        assert!(
            disproofs > 20,
            "the corpus produced only {disproofs} disproofs, which is too few to mean anything"
        );
        Ok(())
    }

    #[test]
    fn containment_is_reflexive_and_antisymmetric() -> TestResult {
        let corpus = corpus()?;
        for pattern in &corpus {
            assert!(
                pattern.contains(pattern).is_yes(),
                "{} must contain itself",
                pattern.as_str()
            );
            assert!(pattern.governs_same_set(pattern));
        }
        for left in &corpus {
            for right in &corpus {
                // "The same set" is exactly proven containment both ways, and a
                // proven containment one way with a disproof the other cannot
                // also be equality.
                assert_eq!(
                    left.governs_same_set(right),
                    left.contains(right).is_yes() && right.contains(left).is_yes()
                );
                if left.contains(right).is_yes() && right.contains(left).is_no() {
                    assert!(
                        !left.governs_same_set(right),
                        "{} contains {} yet claims the same set",
                        left.as_str(),
                        right.as_str()
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn an_exact_pattern_is_contained_by_anything_that_matches_it() -> TestResult {
        assert!(Pattern::Any.contains(&Pattern::exact("anything")).is_yes());
        assert!(
            Pattern::prefix("src")
                .contains(&Pattern::exact("src/a/b"))
                .is_yes()
        );
        assert!(
            Pattern::prefix("src")
                .contains(&Pattern::exact("srcfoo"))
                .is_no()
        );
        assert!(
            Pattern::glob("src/**")?
                .contains(&Pattern::exact("src/a/x.gen.rs"))
                .is_yes()
        );
        assert!(
            Pattern::glob("src/**")?
                .contains(&Pattern::exact("other/x"))
                .is_no()
        );
        Ok(())
    }

    #[test]
    fn an_instantiated_glob_is_always_matched_by_that_glob() -> TestResult {
        // The probe strategy rests on this: filling every wildcard with one
        // character produces a resource inside the glob's own set. If it did
        // not, every witness attempt would fail and the relation would be
        // silently imprecise.
        for pattern in corpus()? {
            if let Pattern::Glob(glob) = &pattern {
                for filler in ['w', 'v'] {
                    let instance = instantiate_glob(glob, filler);
                    assert!(
                        pattern.matches(&instance),
                        "`{glob}` does not match its own instantiation `{instance}`"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn an_empty_prefix_is_the_any_pattern() {
        assert_eq!(Pattern::prefix("/"), Pattern::Any);
        assert_eq!(Pattern::prefix(""), Pattern::Any);
        assert_eq!(Pattern::prefix("///"), Pattern::Any);
        assert_eq!(Pattern::prefix("/").shape(), Shape::Any);
        // A `Prefix` with empty text that arrived from an event still matches
        // everything, and the relation must agree with the matcher.
        let hand_built = Pattern::Prefix(String::new());
        assert!(hand_built.matches("anything"));
        assert!(
            hand_built
                .contains(&Pattern::glob("a/**").unwrap_or(Pattern::Any))
                .is_yes()
        );
    }

    #[test]
    fn shape_describes_the_spelling_and_ranks_nothing() -> TestResult {
        assert_eq!(Pattern::exact("a").shape(), Shape::Exact);
        assert_eq!(Pattern::prefix("a").shape(), Shape::Prefix);
        assert_eq!(Pattern::glob("a")?.shape(), Shape::Glob);
        assert_eq!(Pattern::Any.shape(), Shape::Any);
        assert_eq!(Shape::Glob.to_string(), "glob");
        // Two different shapes, one set: a shape is not a rank.
        assert_ne!(Pattern::exact("a").shape(), Pattern::glob("a")?.shape());
        assert!(Pattern::exact("a").governs_same_set(&Pattern::glob("a")?));
        Ok(())
    }

    #[test]
    fn an_empty_or_nul_glob_is_refused() {
        assert!(Pattern::glob("").is_err());
        assert!(Pattern::glob("a\0b").is_err());
    }

    /// The shapes this module is asked about, including every spelling of
    /// "everything" that has failed a review.
    fn corpus() -> Result<Vec<Pattern>, Box<dyn std::error::Error>> {
        let mut patterns = vec![Pattern::Any];
        for text in ["a", "a/b", "src", "src/main.rs", ".git", "x"] {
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
            "src/**",
            "src/**/*.gen.rs",
            "src/a/**",
            ".git/**",
        ] {
            patterns.push(Pattern::glob(glob)?);
        }
        Ok(patterns)
    }
}
