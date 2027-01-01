//! What `replen doctor --vault` reports: the path, the note count, the links that
//! go nowhere, and the notes whose folder and frontmatter disagree.
//!
//! # Why a report and not a refusal
//!
//! A broken link is not a malformed note. The note parses, it says something,
//! and what it says points at a note that is not there - which is a fact about
//! the vault, not about the file. Refusing to load the vault over it would make
//! one bad link hide every other note, and the fix is a human writing the
//! missing note or correcting the link. So the four questions are answered
//! together, and the exit code is the caller's to choose.
//!
//! A *malformed* note is a refusal, because the parser cannot say what it says.
//!
//! # The four questions
//!
//! | Question | Why it is asked |
//! |---|---|
//! | Where is the vault | so the operator can look at it |
//! | How many notes | so "0" is distinguishable from "the wrong directory" |
//! | Which links are broken | a wikilink to a note that does not exist is a claim about knowledge that is not there |
//! | Does the folder match the visibility | an exporter trusts one of the two, and they disagree |
//!
//! # What a link is resolved against
//!
//! The rule lives in [`crate::replen_vault::links`], which is the one resolver this crate
//! has: path, then stem, then title, then the anchor checked against the note
//! the link landed on. This module asks it and prints the answer, so a report
//! and an index cannot disagree about a link.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::replen_vault::error::VaultError;
use crate::replen_vault::layout::{Vault, Visibility};
use crate::replen_vault::links::LinkGraph;
use crate::replen_vault::note::NotePath;

pub use crate::replen_vault::links::{BrokenLink, LinkProblem};

/// A note whose folder and frontmatter disagree about who may read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibilityMismatch {
    /// The note.
    pub note: NotePath,
    /// What the folder declares.
    pub expected: Visibility,
    /// What the frontmatter declares, `None` when it declares nothing.
    pub declared: Option<String>,
}

impl core::fmt::Display for VisibilityMismatch {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.declared {
            Some(declared) => write!(
                formatter,
                "{}: declares `{declared}`, but its folder means `{}`",
                self.note, self.expected
            ),
            None => write!(
                formatter,
                "{}: declares no `visibility`, but its folder means `{}`",
                self.note, self.expected
            ),
        }
    }
}

/// The answer to the four questions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultReport {
    root: PathBuf,
    note_count: usize,
    broken_links: Vec<BrokenLink>,
    visibility_mismatches: Vec<VisibilityMismatch>,
}

impl VaultReport {
    /// The vault root.
    #[must_use]
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// How many notes the vault holds.
    #[must_use]
    pub const fn note_count(&self) -> usize {
        self.note_count
    }

    /// The links that do not land, in note and line order.
    #[must_use]
    pub fn broken_links(&self) -> &[BrokenLink] {
        &self.broken_links
    }

    /// The notes whose folder and frontmatter disagree.
    #[must_use]
    pub fn visibility_mismatches(&self) -> &[VisibilityMismatch] {
        &self.visibility_mismatches
    }

    /// Whether there is nothing to fix.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.broken_links.is_empty() && self.visibility_mismatches.is_empty()
    }

    /// The report as the plain text `replen doctor --vault` prints.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!(
            "vault: {}\nnotes: {}\n",
            self.root.display(),
            self.note_count
        );

        if self.broken_links.is_empty() {
            out.push_str("broken links: 0\n");
        } else {
            let _ = writeln!(out, "broken links: {}", self.broken_links.len());
            for link in &self.broken_links {
                let _ = writeln!(out, "  {link}");
            }
        }

        if self.visibility_mismatches.is_empty() {
            out.push_str("visibility: every folder agrees with its notes\n");
        } else {
            let _ = writeln!(
                out,
                "visibility: {} note(s) disagree with their folder",
                self.visibility_mismatches.len()
            );
            for mismatch in &self.visibility_mismatches {
                let _ = writeln!(out, "  {mismatch}");
            }
        }

        out
    }
}

impl Vault {
    /// Answer the four questions about this vault.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError`] when a note cannot be read or parsed: a malformed
    /// note is a refusal, not a finding, because the parser cannot say what the
    /// note says.
    pub fn report(&self) -> Result<VaultReport, VaultError> {
        let notes = self.load()?;
        let broken_links = LinkGraph::of_notes(&notes).broken().to_vec();

        let mut visibility_mismatches = Vec::new();
        for note in &notes {
            let Some(expected) = note.path().folder().and_then(Visibility::of_folder) else {
                continue;
            };
            let declared = note
                .document()
                .frontmatter()
                .and_then(|frontmatter| frontmatter.scalar("visibility"));
            let agrees = declared
                .and_then(Visibility::parse)
                .is_some_and(|declared| declared == expected);
            if !agrees {
                visibility_mismatches.push(VisibilityMismatch {
                    note: note.path().clone(),
                    expected,
                    declared: declared.map(str::to_owned),
                });
            }
        }

        Ok(VaultReport {
            root: self.root().to_path_buf(),
            note_count: notes.len(),
            broken_links,
            visibility_mismatches,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_link_renders_with_its_note_and_line() -> Result<(), Box<dyn std::error::Error>> {
        let link = BrokenLink {
            note: NotePath::parse("public/a.md")?,
            line: 3,
            target: String::from("[[Missing]]"),
            problem: LinkProblem::NoSuchNote,
        };
        assert_eq!(
            link.to_string(),
            "public/a.md:3: [[Missing]] no note answers to that name"
        );
        Ok(())
    }

    #[test]
    fn a_visibility_mismatch_says_what_the_folder_means() -> Result<(), Box<dyn std::error::Error>>
    {
        let mismatch = VisibilityMismatch {
            note: NotePath::parse("public/a.md")?,
            expected: Visibility::Public,
            declared: Some(String::from("internal")),
        };
        assert_eq!(
            mismatch.to_string(),
            "public/a.md: declares `internal`, but its folder means `public`"
        );
        Ok(())
    }
}
