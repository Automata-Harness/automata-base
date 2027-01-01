//! The note leg of retrieval: the graph's full-text answers about notes.
//!
//! # Why this module is thin, and why it exists anyway
//!
//! The graph already answers "which notes match this query" (`Graph::search_notes`
//! over `fts_notes`). What the retrieval layer adds is the *shape* a caller
//! works with, and the proof that the answer is live. That proof is not
//! decoration: `fts_notes` is an external-content table kept current by
//! triggers, and SQLite's `integrity-check` does **not** notice a stale entry
//! in one. A missing or broken update trigger therefore leaves a note that
//! matches a word it no longer contains, and nothing but a query notices.
//!
//! So the tests here are the instrument's control:
//!
//! - a word that appears only in a **heading** is found, which is what makes
//!   the index's choice of `body` (the note's text after the frontmatter,
//!   headings included) worth anything;
//! - a word the note **used to** contain stops being found after the note is
//!   re-indexed. That assertion can fail - delete the `fts_notes_update`
//!   trigger and it does - and it is the only kind of check that catches a
//!   stale full-text row.
//!
//! # What this is not
//!
//! Not the fusion. [`crate::replen_knowledge::context`] ranks notes, decisions, symbols, labels,
//! graph neighbours and code excerpts together, applies the answer's budget and
//! carries the provenance envelope; this is the note leg that fusion composes.
//! V4.5 adds the coverage signal on top: section-level hits, coverage status,
//! and freshness participating in the rank.

use crate::replen_graph::{Graph, GraphError, NoteRecord};

/// One note the full-text index matched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoteHit {
    /// The vault-relative path.
    pub path: String,
    /// The note's title.
    pub title: String,
}

impl From<NoteRecord> for NoteHit {
    fn from(record: NoteRecord) -> Self {
        Self {
            path: record.path,
            title: record.title,
        }
    }
}

/// The notes matching `query`, best first, at most `limit`.
///
/// A query with no word in it - empty, or nothing but punctuation - matches
/// nothing rather than everything, because a search that answers "all notes"
/// for an empty string is a search that fills a budget with noise.
///
/// # Errors
///
/// Returns [`GraphError`] when the graph cannot be read.
pub fn find_notes(graph: &Graph, query: &str, limit: usize) -> Result<Vec<NoteHit>, GraphError> {
    Ok(graph
        .search_notes(query, limit)?
        .into_iter()
        .map(NoteHit::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::{NoteSpec, Snapshot};

    /// Write one note's row, the way the vault's index writes it.
    fn write_note(
        graph: &mut Graph,
        path: &str,
        title: &str,
        body: &str,
    ) -> Result<(), GraphError> {
        let mut batch = Snapshot::new();
        batch.note(NoteSpec::new(path, title, body, "hash")?);
        graph.write(&batch)?;
        Ok(())
    }

    #[test]
    fn note_search_finds_a_word_that_appears_only_in_a_heading() -> Result<(), GraphError> {
        let mut graph = Graph::open_in_memory()?;
        write_note(
            &mut graph,
            "public/a.md",
            "A note",
            "## Zephyr\n\nThe body says nothing more.\n",
        )?;

        let hits = find_notes(&graph, "zephyr", 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "public/a.md");
        assert_eq!(hits[0].title, "A note");

        Ok(())
    }

    #[test]
    fn note_search_forgets_a_word_the_note_no_longer_has() -> Result<(), GraphError> {
        let mut graph = Graph::open_in_memory()?;
        write_note(&mut graph, "public/a.md", "A", "alpha beta")?;

        // The instrument works: the word is found before the note changes.
        assert_eq!(find_notes(&graph, "beta", 10)?.len(), 1);

        // The note is re-indexed under the same path with a different body.
        write_note(&mut graph, "public/a.md", "A", "alpha gamma")?;

        // The control. A full-text row that was not updated still matches
        // `beta`, and `integrity-check` would not say so; this does.
        assert!(
            find_notes(&graph, "beta", 10)?.is_empty(),
            "the full-text row is stale: the note no longer says `beta`"
        );
        assert_eq!(find_notes(&graph, "gamma", 10)?.len(), 1);

        Ok(())
    }

    #[test]
    fn note_search_of_a_query_with_no_word_finds_nothing() -> Result<(), GraphError> {
        let mut graph = Graph::open_in_memory()?;
        write_note(&mut graph, "public/a.md", "A", "alpha")?;
        assert_eq!(find_notes(&graph, "", 10)?.len(), 0);
        assert_eq!(find_notes(&graph, "!!!", 10)?.len(), 0);
        Ok(())
    }

    #[test]
    fn note_search_respects_its_limit() -> Result<(), GraphError> {
        let mut graph = Graph::open_in_memory()?;
        for index in 0..3 {
            write_note(
                &mut graph,
                &format!("public/{index}.md"),
                "Shared",
                "the same word in every note",
            )?;
        }
        assert_eq!(find_notes(&graph, "shared", 10)?.len(), 3);
        assert_eq!(find_notes(&graph, "shared", 2)?.len(), 2);
        Ok(())
    }
}
