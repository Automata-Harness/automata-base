//! Merging the two tiers: a precise definition wins, an approximate one is kept
//! only when no precise definition covers it.

mod support;

use std::error::Error;

use replen_base::replen_graph::{Range, ScipOccurrence, SymbolKind};
use replen_base::replen_resolve::{Definition, merge};
use support::project;

/// A definition whose declaration spans `start..end` on one line.
fn spanning(
    project: &replen_base::replen_graph::ProjectKey,
    file: &str,
    qualified: &str,
    start: u32,
    end: u32,
) -> Result<Definition, Box<dyn Error>> {
    let key = replen_base::replen_graph::local_key(file, qualified);
    Ok(Definition::new(
        project,
        key,
        qualified,
        SymbolKind::Function,
        file,
        Range::new(0, start, 0, end)?,
    )?)
}

#[test]
fn a_precise_definition_wins_over_the_approximate_one_it_covers() -> Result<(), Box<dyn Error>> {
    // The two tiers disagree about the key: the extractor wrote `path#name` and
    // the indexer keyed the same definition by its SCIP symbol. Cloning the
    // approximate row and calling `precise` would keep one identity and prove
    // nothing about position, so the precise row is built on its own key and
    // only containment can drop the approximate one.
    let core = project("core")?;
    let occurrence = ScipOccurrence::new(
        "scip-rust cargo . . open().",
        "a.rs",
        Range::new(0, 3, 0, 7)?,
    )?;
    let approximate = spanning(&core, "a.rs", "open", 0, 20)?;
    let precise = Definition::new(
        &core,
        "scip-rust cargo . . open().",
        "open",
        SymbolKind::Function,
        "a.rs",
        Range::new(0, 3, 0, 7)?,
    )?
    .precise(&occurrence);
    assert_ne!(precise.key(), approximate.key());

    let merged = merge(
        std::slice::from_ref(&precise),
        std::slice::from_ref(&approximate),
    );
    assert_eq!(merged.kept, [precise]);
    assert_eq!(merged.dropped, [approximate]);
    assert_eq!(merged.precise(), 1);
    assert_eq!(merged.approximate(), 0);
    Ok(())
}

#[test]
fn an_approximate_definition_no_precise_one_covers_is_kept() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let occurrence = ScipOccurrence::new(
        "scip-rust cargo . . open().",
        "a.rs",
        Range::new(0, 3, 0, 7)?,
    )?;
    let covered = spanning(&core, "a.rs", "open", 0, 20)?;
    let uncovered = spanning(&core, "a.rs", "close", 40, 60)?;
    let precise = covered.clone().precise(&occurrence);

    let merged = merge(
        std::slice::from_ref(&precise),
        &[covered.clone(), uncovered.clone()],
    );
    assert_eq!(merged.dropped, [covered]);
    assert_eq!(merged.kept.len(), 2);
    assert!(merged.kept.contains(&precise));
    assert!(merged.kept.contains(&uncovered));
    assert_eq!(merged.precise(), 1);
    assert_eq!(merged.approximate(), 1);
    Ok(())
}

#[test]
fn a_precise_definition_of_another_name_does_not_cover_a_declaration() -> Result<(), Box<dyn Error>>
{
    // The precise token for `Store::open` sits inside the approximate extent of
    // `Store`. They are two definitions, and the type's row must survive: this
    // is the case that a naive range containment would get wrong.
    let core = project("core")?;
    let occurrence = ScipOccurrence::new(
        "scip-rust cargo . . open().",
        "a.rs",
        Range::new(1, 3, 1, 7)?,
    )?;
    let store = Definition::new(
        &core,
        replen_base::replen_graph::local_key("a.rs", "Store"),
        "Store",
        SymbolKind::Type,
        "a.rs",
        Range::new(0, 0, 4, 1)?,
    )?;
    let open = Definition::new(
        &core,
        replen_base::replen_graph::local_key("a.rs", "Store::open"),
        "Store::open",
        SymbolKind::Method,
        "a.rs",
        Range::new(1, 3, 1, 7)?,
    )?
    .precise(&occurrence);

    let merged = merge(std::slice::from_ref(&open), std::slice::from_ref(&store));
    assert_eq!(merged.dropped, [] as [Definition; 0]);
    assert_eq!(merged.kept.len(), 2);
    assert!(merged.kept.contains(&store));
    assert!(merged.kept.contains(&open));
    Ok(())
}

#[test]
fn one_identity_is_one_row_and_the_precise_row_is_the_one() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let occurrence = ScipOccurrence::new(
        "scip-rust cargo . . open().",
        "a.rs",
        Range::new(0, 3, 0, 7)?,
    )?;
    // The two sightings disagree about the range, which is exactly what happens
    // when one tier sees a declaration and the other sees a name token.
    let approximate = spanning(&core, "a.rs", "open", 0, 20)?;
    let precise = spanning(&core, "a.rs", "open", 0, 3)?.precise(&occurrence);

    let merged = merge(
        std::slice::from_ref(&precise),
        std::slice::from_ref(&approximate),
    );
    assert_eq!(merged.kept.len(), 1);
    assert_eq!(merged.kept.first().map(Definition::is_precise), Some(true));
    Ok(())
}

#[test]
fn merging_is_deterministic_across_runs_and_input_orders() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let occurrence = ScipOccurrence::new(
        "scip-rust cargo . . open().",
        "a.rs",
        Range::new(0, 3, 0, 7)?,
    )?;
    let approximate_first = spanning(&core, "a.rs", "open", 0, 20)?;
    let approximate_second = spanning(&core, "a.rs", "close", 40, 60)?;
    let precise = approximate_first.clone().precise(&occurrence);

    let forwards = merge(
        std::slice::from_ref(&precise),
        &[approximate_first.clone(), approximate_second.clone()],
    );
    let again = merge(
        std::slice::from_ref(&precise),
        &[approximate_first.clone(), approximate_second.clone()],
    );
    let backwards = merge(&[precise], &[approximate_second, approximate_first.clone()]);

    assert_eq!(forwards, again);
    assert_eq!(forwards.kept, backwards.kept);
    assert_eq!(forwards.dropped, backwards.dropped);
    assert_eq!(forwards.dropped, [approximate_first]);
    Ok(())
}
