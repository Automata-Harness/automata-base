//! The report `replen doctor --vault` prints: path, note count, broken links,
//! visibility.
//!
//! # Why these four, and why together
//!
//! A vault that parses can still be wrong in ways no single note reveals: a
//! link to a note that was renamed, a link to a heading that was edited, a note
//! filed in `public/` that declares itself `internal`. Each is a fact about the
//! *vault*, not about the file, so each is a finding rather than a refusal. The
//! report answers all four at once because a reader with one broken link should
//! not have to fix it to discover the second.
//!
//! # What is not a finding
//!
//! A note outside the three folders. `public/`, `internal/` and `_meta/` are
//! the folders that *declare* a visibility; a note at the vault root declares
//! its own and is answerable to nobody, which is what makes a vault-level
//! README legal.

#[path = "common/report.rs"]
mod common;

use std::error::Error;

use replen_base::replen_vault::{LinkProblem, Vault};

#[test]
fn the_fixture_vault_reports_cleanly() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let report = vault.report()?;

    assert_eq!(report.note_count(), common::NOTES.len());
    assert_eq!(report.root(), vault.root());
    assert!(
        report.broken_links().is_empty(),
        "the fixtures link to notes and headings that exist: {:?}",
        report.broken_links()
    );
    assert!(
        report.visibility_mismatches().is_empty(),
        "every fixture declares the visibility its folder means: {:?}",
        report.visibility_mismatches()
    );
    assert!(report.is_clean());

    let text = report.render();
    assert!(text.contains("vault: "), "{text}");
    assert!(text.contains("notes: 10"), "{text}");
    assert!(text.contains("broken links: 0"), "{text}");
    assert!(text.contains("visibility: every folder agrees"), "{text}");

    Ok(())
}

#[test]
fn a_link_to_a_note_that_is_not_there_is_reported_with_its_line() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\nSee [[Missing]].\n",
    )];
    let dir = common::workspace("broken-note", &notes)?;
    let report = Vault::discover(dir.path())?.report()?;

    assert_eq!(report.broken_links().len(), 1);
    let link = &report.broken_links()[0];
    assert_eq!(link.note.as_str(), "public/a.md");
    assert_eq!(link.line, 6);
    assert_eq!(link.target, "[[Missing]]");
    assert_eq!(link.problem, LinkProblem::NoSuchNote);
    assert!(
        report.render().contains("public/a.md:6: [[Missing]]"),
        "{}",
        report.render()
    );

    Ok(())
}

#[test]
fn a_link_to_a_heading_or_a_block_that_is_not_there_is_reported() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\n# Present\n\ntext ^here\n",
        ),
        (
            "internal/b.md",
            "---\ntitle: B\nvisibility: internal\n---\n\n[[a#Present]] [[a#Absent]] \
             [[a#^here]] [[a#^gone]]\n",
        ),
    ];
    let dir = common::workspace("anchors", &notes)?;
    let report = Vault::discover(dir.path())?.report()?;

    let problems: Vec<(String, LinkProblem)> = report
        .broken_links()
        .iter()
        .map(|link| (link.target.clone(), link.problem.clone()))
        .collect();

    assert_eq!(
        problems,
        vec![
            (
                String::from("[[a#Absent]]"),
                LinkProblem::NoSuchHeading {
                    heading: String::from("Absent")
                }
            ),
            (
                String::from("[[a#^gone]]"),
                LinkProblem::NoSuchBlock {
                    block: String::from("gone")
                }
            ),
        ],
        "the two anchors that exist must resolve and the two that do not must be reported"
    );

    Ok(())
}

#[test]
fn a_link_two_notes_answer_to_is_ambiguous_rather_than_guessed() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 3] = [
        (
            "public/duplicate.md",
            "---\ntitle: One\nvisibility: public\n---\n\na\n",
        ),
        (
            "internal/duplicate.md",
            "---\ntitle: Two\nvisibility: internal\n---\n\nb\n",
        ),
        (
            "internal/linker.md",
            "---\ntitle: L\nvisibility: internal\n---\n\n[[duplicate]]\n",
        ),
    ];
    let dir = common::workspace("ambiguous", &notes)?;
    let report = Vault::discover(dir.path())?.report()?;

    assert_eq!(report.broken_links().len(), 1);
    match &report.broken_links()[0].problem {
        LinkProblem::Ambiguous { candidates } => {
            let names: Vec<&str> = candidates
                .iter()
                .map(replen_base::replen_vault::NotePath::as_str)
                .collect();
            assert_eq!(names, vec!["internal/duplicate.md", "public/duplicate.md"]);
        }
        other => return Err(format!("expected an ambiguity, found {other:?}").into()),
    }

    Ok(())
}

#[test]
fn a_folder_that_disagrees_with_its_note_is_reported() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 4] = [
        (
            "public/wrong.md",
            "---\ntitle: W\nvisibility: internal\n---\n\nx\n",
        ),
        ("internal/silent.md", "---\ntitle: S\n---\n\nx\n"),
        (
            "public/unknown.md",
            "---\ntitle: U\nvisibility: secret\n---\n\nx\n",
        ),
        (
            "public/right.md",
            "---\ntitle: R\nvisibility: public\n---\n\nx\n",
        ),
    ];
    let dir = common::workspace("visibility", &notes)?;
    let report = Vault::discover(dir.path())?.report()?;

    let found: Vec<(String, String, Option<String>)> = report
        .visibility_mismatches()
        .iter()
        .map(|mismatch| {
            (
                mismatch.note.to_string(),
                mismatch.expected.to_string(),
                mismatch.declared.clone(),
            )
        })
        .collect();

    assert_eq!(
        found,
        vec![
            (
                String::from("internal/silent.md"),
                String::from("internal"),
                None
            ),
            (
                String::from("public/unknown.md"),
                String::from("public"),
                Some(String::from("secret"))
            ),
            (
                String::from("public/wrong.md"),
                String::from("public"),
                Some(String::from("internal"))
            ),
        ],
        "the note that agrees must not be reported, and the three that do not must be"
    );

    let text = report.render();
    assert!(text.contains("3 note(s) disagree"), "{text}");
    assert!(
        text.contains("declares no `visibility`, but its folder means `internal`"),
        "{text}"
    );

    Ok(())
}

#[test]
fn a_note_outside_the_three_folders_is_answerable_to_nobody() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "README.md",
            "# The vault\n\nExplains the vault, and declares nothing.\n",
        ),
        (
            "elsewhere/note.md",
            "---\ntitle: E\nvisibility: public\n---\n\nx\n",
        ),
    ];
    let dir = common::workspace("unfiled", &notes)?;
    let report = Vault::discover(dir.path())?.report()?;

    assert_eq!(report.note_count(), 2);
    assert!(
        report.visibility_mismatches().is_empty(),
        "an unfiled note has no folder rule to break: {:?}",
        report.visibility_mismatches()
    );

    Ok(())
}
