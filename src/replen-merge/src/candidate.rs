//! One item waiting to land: its reviewed commit, its lane, and what it needs.
//!
//! A candidate is not a branch. It is the pair the queue actually needs: the
//! commit a reviewer passed, and the item whose lane will be merged. Everything
//! else is looked up through `replen-git`'s [`LaneName`], so the branch, the
//! worktree and the review checkout cannot disagree about which item is meant.
//!
//! # The reviewed commit is checked when the candidate is built
//!
//! [`Candidate::new`] accepts a full commit id and nothing else. A branch, a
//! tag or a short id would let the tree move between the gate run and the
//! merge, which is the one thing "frozen" forbids. The lane adapter checks the
//! second half - that the reviewed commit is an ancestor of the lane and that
//! no non-merge commit came after it - because only it can ask git.
//!
//! # The merge message is built here
//!
//! `scripts/check-commit-msg` refuses `Merge branch 'x' into y`, and it is
//! right to: the message is the record of what landed. [`Candidate::merge_message`]
//! writes the same shape the coordinator's board script writes, with the item
//! and the branch as trailers and the reviewed commit named in the body. The
//! subject is truncated at a character boundary so a long title cannot make the
//! check red after the merge already happened.

use crate::replen_git::LaneName;

use crate::replen_merge::error::CandidateError;
use crate::replen_merge::gate::Gate;

/// The longest subject the commit checker accepts, in characters.
const SUBJECT_LIMIT: usize = 72;

/// The subject every landing merge starts with.
const SUBJECT_PREFIX: &str = "feat(merge): land ";

/// An item that may land: one reviewed commit, one lane, and its dependencies.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Candidate {
    item: LaneName,
    title: String,
    reviewed: String,
    deps: Vec<LaneName>,
    focused: Vec<Gate>,
}

impl Candidate {
    /// A candidate for `item` whose reviewed commit is `reviewed`.
    ///
    /// # Errors
    ///
    /// [`CandidateError::EmptyTitle`], [`CandidateError::MultilineTitle`] and
    /// [`CandidateError::InvalidCommit`].
    pub fn new(
        item: LaneName,
        title: impl Into<String>,
        reviewed: impl Into<String>,
    ) -> Result<Self, CandidateError> {
        let title = title.into().trim().to_owned();
        if title.is_empty() {
            return Err(CandidateError::EmptyTitle { item });
        }
        if title.chars().any(char::is_control) {
            return Err(CandidateError::MultilineTitle { item });
        }
        let reviewed = reviewed.into();
        if !is_full_commit(&reviewed) {
            return Err(CandidateError::InvalidCommit { commit: reviewed });
        }
        Ok(Self {
            item,
            title,
            reviewed,
            deps: Vec::new(),
            focused: Vec::new(),
        })
    }

    /// Declare the items that must land first.
    ///
    /// # Errors
    ///
    /// [`CandidateError::SelfDependency`] when the item names itself. A
    /// duplicate dependency is harmless and kept as given; the order treats it
    /// once.
    pub fn with_deps<I>(mut self, deps: I) -> Result<Self, CandidateError>
    where
        I: IntoIterator<Item = LaneName>,
    {
        self.deps = deps.into_iter().collect();
        if self.deps.contains(&self.item) {
            return Err(CandidateError::SelfDependency { item: self.item });
        }
        Ok(self)
    }

    /// Add the focused gates: the item's acceptance commands.
    #[must_use]
    pub fn with_focused<I>(mut self, focused: I) -> Self
    where
        I: IntoIterator<Item = Gate>,
    {
        self.focused = focused.into_iter().collect();
        self
    }

    /// The item.
    #[must_use]
    pub const fn item(&self) -> &LaneName {
        &self.item
    }

    /// The item's title, in the imperative.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The full commit the reviewer passed.
    #[must_use]
    pub fn reviewed(&self) -> &str {
        &self.reviewed
    }

    /// The items that must land first.
    #[must_use]
    pub fn deps(&self) -> &[LaneName] {
        &self.deps
    }

    /// The item's acceptance commands, rerun in the lane before landing.
    #[must_use]
    pub fn focused(&self) -> &[Gate] {
        &self.focused
    }

    /// The branch the item's lane checks out.
    #[must_use]
    pub fn branch(&self) -> String {
        self.item.branch()
    }

    /// The landing commit's message.
    ///
    /// The subject is `<prefix><item> <title>`, capped below the checker's 72
    /// characters. The trailers name the item, the branch and the reviewed
    /// commit, so the merge commit itself says which tree was attested.
    #[must_use]
    pub fn merge_message(&self) -> String {
        let head = format!("{SUBJECT_PREFIX}{} ", self.item);
        let room = SUBJECT_LIMIT
            .saturating_sub(1)
            .saturating_sub(head.chars().count());
        let title: String = self.title.chars().take(room).collect();
        let title = title
            .trim_end_matches([' ', '.', ',', ';', ':', '!', '?'])
            .trim_end();
        let subject = if title.is_empty() {
            format!("{SUBJECT_PREFIX}{}", self.item)
        } else {
            format!("{head}{title}")
        };
        format!(
            "{subject}\n\nItem: {}\nBranch: {}\nReviewed: {}\n",
            self.item,
            self.branch(),
            self.reviewed
        )
    }
}

/// Whether `text` is a full lowercase SHA-1 or SHA-256 commit id.
#[must_use]
pub fn is_full_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use crate::replen_git::LaneName;

    use super::{Candidate, is_full_commit};
    use crate::replen_merge::error::CandidateError;
    use crate::replen_merge::gate::Gate;

    fn lane(name: &str) -> LaneName {
        match LaneName::new(name) {
            Ok(lane) => lane,
            Err(error) => panic!("{name} must be a lane name: {error}"),
        }
    }

    fn reviewed() -> String {
        String::from("0123456789abcdef0123456789abcdef01234567")
    }

    fn candidate() -> Candidate {
        match Candidate::new(
            lane("A6.9"),
            "Merge queue, gates, conflict handling",
            reviewed(),
        ) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the candidate must be valid: {error}"),
        }
    }

    #[test]
    fn a_full_commit_is_the_only_frozen_commit() {
        assert!(is_full_commit(&reviewed()));
        assert!(is_full_commit(&"a".repeat(64)));
        assert!(!is_full_commit("replen/dev-A6.9"));
        assert!(!is_full_commit("0123456"));
        assert!(
            !is_full_commit("0123456789ABCDEF0123456789abcdef01234567"),
            "git renders a commit id lowercase"
        );
    }

    #[test]
    fn a_title_is_one_line_and_not_empty() {
        assert!(matches!(
            Candidate::new(lane("A6.9"), "   ", reviewed()),
            Err(CandidateError::EmptyTitle { .. })
        ));
        assert!(matches!(
            Candidate::new(lane("A6.9"), "two\nlines", reviewed()),
            Err(CandidateError::MultilineTitle { .. })
        ));
    }

    #[test]
    fn an_invalid_commit_is_refused_with_the_text() {
        match Candidate::new(lane("A6.9"), "land the queue", "HEAD") {
            Err(CandidateError::InvalidCommit { commit }) => assert_eq!(commit, "HEAD"),
            other => panic!("an invalid commit was accepted: {other:?}"),
        }
    }

    #[test]
    fn a_candidate_cannot_depend_on_itself() {
        let result = candidate().with_deps([lane("A6.9")]);
        assert!(matches!(result, Err(CandidateError::SelfDependency { .. })));
    }

    #[test]
    fn the_merge_message_satisfies_the_commit_checker() {
        let message = candidate().merge_message();
        let mut lines = message.lines();
        let subject = lines.next().unwrap_or_default();
        assert!(
            subject.len() < 72,
            "subject is {} characters",
            subject.len()
        );
        assert!(subject.starts_with("feat(merge): land A6.9 "));
        assert!(!subject.ends_with('.'), "a subject has no trailing period");
        assert!(message.contains("\nItem: A6.9\n"));
        assert!(message.contains("\nBranch: replen/dev-A6.9\n"));
        assert!(message.contains(&format!("\nReviewed: {}\n", reviewed())));
    }

    #[test]
    fn a_long_title_is_truncated_below_the_subject_limit() {
        let long = "x".repeat(200);
        let candidate = match Candidate::new(lane("A6.9"), long, reviewed()) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the candidate must be valid: {error}"),
        };
        let message = candidate.merge_message();
        let subject = message.lines().next().unwrap_or_default();
        assert!(
            subject.len() < 72,
            "subject is {} characters",
            subject.len()
        );
        assert!(subject.starts_with("feat(merge): land A6.9 "));
    }

    #[test]
    fn the_focused_gates_are_the_items_acceptance_commands() {
        let candidate = candidate().with_focused([Gate::labelled("unit", "cargo").with_args([
            "test",
            "-p",
            "replen-merge",
        ])]);
        assert_eq!(candidate.focused().len(), 1);
        assert_eq!(candidate.focused()[0].label(), "unit");
    }
}
