//! The symbol map's consumer: a real note index, mapped onto a catalog.
//!
//! # Why this file exists
//!
//! Every unit test of `SymbolMap` builds its `SymbolNote` from a literal, which
//! proves the map's rules and proves nothing about the step before it: a note a
//! user wrote, parsed and indexed, becoming the claims the map resolves. This
//! file is that step. The vault is built with `common::workspace` under
//! `/tmp/opencode`, indexed by the real [`NoteIndex`], and the resulting
//! [`IndexedNote`]s are converted by the production `From<&IndexedNote> for
//! SymbolNote` before `SymbolMap::build` runs.
//!
//! [`IndexedNote`]: replen_base::replen_vault::IndexedNote

#[path = "common/symbols.rs"]
mod common;

use std::error::Error;

use replen_base::replen_graph::{Confidence, ProjectKey, Range, SymbolRef};
use replen_base::replen_vault::{
    CodeSymbol, NoteIndex, NotePath, ResolutionMethod, SymbolMap, SymbolNote, SymbolNotes, Vault,
    Vocabulary,
};

/// A catalog symbol, from the four facts the mapping reads.
fn symbol(
    project: &str,
    key: &str,
    human: &str,
    file: &str,
    lines: (u32, u32),
) -> Result<CodeSymbol, Box<dyn Error>> {
    let project = ProjectKey::parse(project)?;
    let id = SymbolRef::new(&project, key)?;
    let range = Range::new(lines.0, 0, lines.1, 0)?;
    Ok(CodeSymbol::new(id, human, file, range)?)
}

/// A catalog symbol a precise indexer saw.
fn precise(symbol: CodeSymbol, scip_id: &str) -> Result<CodeSymbol, Box<dyn Error>> {
    Ok(symbol.precise(scip_id)?)
}

#[test]
fn symbol_mapping_resolves_the_claims_of_a_real_note_index() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/kernel.md",
        "---\ntitle: Kernel spawn\nvisibility: public\nclaims:\n  \
         - alpha::Kernel::spawn\n  - src/beta/mod.rs\n---\n\n\
         The kernel starts a process.\n",
    )];
    let dir = common::workspace("symbols-index", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let vocabulary = Vocabulary::new().with_projects(["alpha"]);
    let index = NoteIndex::build_in(&vault, &vocabulary)?;

    let path = NotePath::parse("public/kernel.md")?;
    let indexed = index.note(&path).ok_or("the note is not indexed")?;
    assert_eq!(indexed.claims().len(), 2);

    // The production conversion, not a hand-built literal: the claims come from
    // the note the fixture wrote, through the parser and the frontmatter.
    let mapped: Vec<SymbolNote> = index.notes().iter().map(SymbolNote::from).collect();
    assert_eq!(mapped.len(), 1);
    assert_eq!(mapped[0].path(), &path);
    assert_eq!(mapped[0].claims().len(), 2);
    for (symbol_claim, claim) in mapped[0].claims().iter().zip(indexed.claims()) {
        assert_eq!(symbol_claim.target(), claim.target());
        assert_eq!(symbol_claim.line(), claim.line());
    }

    let spawn = precise(
        symbol(
            "alpha",
            "src/a.rs#Kernel::spawn",
            "Kernel::spawn",
            "src/a.rs",
            (10, 12),
        )?,
        "scip spawn",
    )?;
    let open = symbol(
        "alpha",
        "src/beta/mod.rs#beta::open",
        "beta::open",
        "src/beta/mod.rs",
        (3, 4),
    )?;
    let map = SymbolMap::build(&mapped, &[spawn.clone(), open.clone()], &[]);

    let view = map
        .symbols_for_note(&path)
        .ok_or("the indexed note did not reach the map")?;
    assert_eq!(view.links().len(), 2);
    assert_eq!(view.links()[0].symbol(), spawn.id());
    assert_eq!(view.links()[0].method(), ResolutionMethod::Qualified);
    assert_eq!(view.links()[0].confidence(), Confidence::Resolved);
    assert_eq!(view.links()[1].symbol(), open.id());
    assert_eq!(view.links()[1].method(), ResolutionMethod::PathGlob);
    assert_eq!(view.links()[1].confidence(), Confidence::Resolved);
    assert_eq!(view.dangling().len(), 0);

    // The code side answers from the same link list.
    match map.notes_for_symbol(spawn.id()) {
        SymbolNotes::Mapped(links) => {
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].note(), &path);
            assert_eq!(links[0].target(), "alpha::Kernel::spawn");
        }
        other @ SymbolNotes::Unmapped(_) => {
            return Err(format!("the spawn symbol is unmapped: {other:?}").into());
        }
    }
    assert!(map.notes_for_symbol(open.id()).is_mapped());
    assert_eq!(map.unmapped_symbols().len(), 0);

    // The precise identity a resolved link saw is what the next build's anchor
    // carries; the file claim leaves none.
    assert_eq!(map.anchors().len(), 1);
    assert_eq!(map.anchors()[0].target(), "alpha::Kernel::spawn");
    assert_eq!(map.anchors()[0].scip_id(), Some("scip spawn"));

    Ok(())
}
