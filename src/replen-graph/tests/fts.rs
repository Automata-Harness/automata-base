//! The full-text indices answer prefix queries over symbols and notes.
//!
//! The indices are FTS5 external-content tables over `symbols` and `notes`, so
//! these tests are also the test that the triggers keep them in step: the rows
//! are written through `Graph::write`, and a symbol the triggers forgot is a
//! symbol search cannot find.

pub mod common;

use std::error::Error;

use common::{TempDir, fixture};
use replen_base::replen_graph::{Graph, fts_query};

fn populated(dir: &TempDir) -> Result<Graph, Box<dyn Error>> {
    let fixture = fixture()?;
    let mut graph = Graph::open(dir.join("graph.db"))?;
    for batch in &fixture.batches {
        graph.write(batch)?;
    }
    Ok(graph)
}

#[test]
fn symbols_are_searchable_by_prefix() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("fts-symbols")?;
    let graph = populated(&dir)?;

    let found = graph.search_symbols("open", 10)?;
    assert_eq!(found.len(), 1, "`open` did not find Store::open: {found:?}");
    assert_eq!(found[0].human_key, "Store::open");
    assert_eq!(
        found[0].site.file.as_str(),
        "src/store.rs",
        "the symbol row does not carry its definition site"
    );

    // A prefix shorter than the name still finds it, which is what the
    // two- and three-character prefix index is for. `sto` is a prefix of all
    // three `Store` names, so the count is the three and not the one.
    assert_eq!(graph.search_symbols("sto", 10)?.len(), 3);
    assert_eq!(graph.search_symbols("ope", 10)?.len(), 1);
    // Two tokens are ANDed, so a query that names both halves of a qualified
    // name finds it and a query that names one half and one wrong word does
    // not.
    assert_eq!(graph.search_symbols("store open", 10)?.len(), 1);
    assert_eq!(graph.search_symbols("store missing", 10)?.len(), 0);
    // The signature is indexed too, so a search by type finds the symbol.
    assert_eq!(graph.search_symbols("Result", 10)?.len(), 1);
    Ok(())
}

#[test]
fn notes_are_searchable() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("fts-notes")?;
    let graph = populated(&dir)?;

    let found = graph.search_notes("log", 10)?;
    assert_eq!(found.len(), 1, "`log` did not find the note: {found:?}");
    assert_eq!(found[0].path, common::NOTE);
    assert_eq!(found[0].title, "The store");
    assert_eq!(graph.search_notes("nothing-like-this", 10)?.len(), 0);
    Ok(())
}

#[test]
fn a_query_with_no_token_matches_nothing() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("fts-empty")?;
    let graph = populated(&dir)?;
    assert_eq!(graph.search_symbols("   ", 10)?.len(), 0);
    assert_eq!(graph.search_symbols("!!!", 10)?.len(), 0);
    assert_eq!(graph.search_notes("", 10)?.len(), 0);
    assert_eq!(fts_query(""), None);
    Ok(())
}

#[test]
fn a_rewritten_symbol_leaves_one_index_entry() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("fts-rewrite")?;
    let mut graph = populated(&dir)?;
    let fixture = fixture()?;

    // The same batch again: the update trigger has to delete the old entry and
    // insert the new one, not add a second.
    for batch in &fixture.batches {
        graph.write(batch)?;
    }
    assert_eq!(graph.search_symbols("open", 10)?.len(), 1);
    assert_eq!(
        graph.search_symbols("store", 10)?.len(),
        3,
        "Store, Store::open and Store::close"
    );
    Ok(())
}
