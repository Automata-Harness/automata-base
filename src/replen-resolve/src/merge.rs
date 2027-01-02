//! Reconciling the two tiers: a precise definition wins.
//!
//! # The rule
//!
//! The same definition is seen twice - once by the extractor, as a declaration's
//! extent, and once by a SCIP index, as the name token inside it. The graph's
//! identity is `(project, key)`, so the two sightings must become one row. The
//! precise sighting wins, and an approximate one is kept only when no precise
//! definition covers it.
//!
//! # What "covers" means, and what it cannot mean here
//!
//! The precise tier's range is a name token and the approximate tier's is the
//! declaration around it, so containment is the only comparison available:
//! an approximate definition is covered when a precise definition with the
//! *same simple name* sits inside its range, in the same file of the same
//! project. The name is part of the test because this crate has no source text:
//! `replen-scip` checks that the bytes under a definition's range spell the
//! symbol's name, and without the bytes a name token inside a differently named
//! declaration (`open` inside `impl Store`) would look like the same definition
//! and would drop a row that is not a duplicate. Requiring the names to agree is
//! the narrowest test that cannot do that, and it costs at most a duplicate row,
//! which the `(project, key)` identity collapses anyway.
//!
//! A definition repeated at the same identity is also one row: the precise one
//! survives, because it is the row that carries `scip_id`.

use crate::replen_resolve::definition::Definition;
/// The outcome of reconciling one file's two sightings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    /// The definitions the graph should hold, precise ones first in the sense
    /// that they are never dropped, and all of them in canonical order.
    pub kept: Vec<Definition>,
    /// The approximate definitions a precise one covered, kept for a report.
    pub dropped: Vec<Definition>,
}

impl Merged {
    /// How many of the kept definitions came from the precise tier.
    #[must_use]
    pub fn precise(&self) -> usize {
        self.kept
            .iter()
            .filter(|definition| definition.is_precise())
            .count()
    }

    /// How many of the kept definitions are approximate only.
    #[must_use]
    pub fn approximate(&self) -> usize {
        self.kept
            .iter()
            .filter(|definition| !definition.is_precise())
            .count()
    }
}

/// Merge the precise tier's definitions with the approximate tier's.
///
/// Both lists are for the same project - the caller runs this per project, or
/// per file - and neither has to be sorted. The result is in canonical order:
/// project, file, position, key.
#[must_use]
pub fn merge(precise: &[Definition], approximate: &[Definition]) -> Merged {
    let mut kept: Vec<Definition> = deduplicated(precise);
    let mut dropped: Vec<Definition> = Vec::new();
    for definition in deduplicated(approximate) {
        if kept.iter().any(|held| covers(held, &definition)) {
            dropped.push(definition);
        } else {
            kept.push(definition);
        }
    }
    sort(&mut kept);
    sort(&mut dropped);
    Merged { kept, dropped }
}

/// One row per identity, with the precise row surviving.
///
/// Sorted by identity and not by position, because two sightings of one
/// definition do not agree on a position: the approximate one is the
/// declaration's extent and the precise one is the name token inside it. Only
/// an identity sort puts them side by side.
fn deduplicated(definitions: &[Definition]) -> Vec<Definition> {
    let mut sorted: Vec<Definition> = definitions.to_vec();
    sorted.sort_by(|left, right| {
        left.project()
            .cmp(right.project())
            .then_with(|| left.key().cmp(right.key()))
    });
    let mut kept: Vec<Definition> = Vec::with_capacity(sorted.len());
    for definition in sorted {
        match kept.last_mut() {
            Some(last)
                if last.project() == definition.project() && last.key() == definition.key() =>
            {
                if definition.is_precise() && !last.is_precise() {
                    *last = definition;
                }
            }
            _ => kept.push(definition),
        }
    }
    kept
}

/// Whether `precise` covers `approximate`: same definition, seen twice.
///
/// Either the two carry one identity - the graph's own rule, one row per
/// `(project, key)` - or the precise range sits inside the approximate range
/// with the same simple name, which is the two tiers agreeing by position.
fn covers(precise: &Definition, approximate: &Definition) -> bool {
    if precise.project() == approximate.project() && precise.key() == approximate.key() {
        return true;
    }
    precise.is_precise()
        && precise.simple() == approximate.simple()
        && approximate.contains(precise)
}

/// Sort definitions into canonical order: project, file, position, key.
fn sort(definitions: &mut [Definition]) {
    definitions.sort_by(|left, right| {
        left.project()
            .cmp(right.project())
            .then_with(|| left.file().cmp(right.file()))
            .then_with(|| left.range().cmp(&right.range()))
            .then_with(|| left.key().cmp(right.key()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_precise_sighting_of_one_identity_replaces_the_approximate_row()
    -> Result<(), Box<dyn std::error::Error>> {
        // Both tiers spell the same key, so this goes through the identity
        // short-circuit at the top of `covers` and proves nothing about
        // position. Containment has its own tests below; keeping them apart is
        // the point, because a broken containment branch hides behind this one.
        let project = crate::replen_graph::ProjectKey::parse("core")?;
        let occurrence = crate::replen_graph::ScipOccurrence::new(
            "scip-rust cargo . . open().",
            "a.rs",
            crate::replen_graph::Range::point(1, 3),
        )?;
        let approximate = Definition::new(
            &project,
            "a.rs#open",
            "open",
            crate::replen_graph::SymbolKind::Function,
            "a.rs",
            crate::replen_graph::Range::new(1, 0, 3, 1)?,
        )?;
        let precise = approximate.clone().precise(&occurrence);
        assert_eq!(precise.key(), approximate.key());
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
    fn a_precise_definition_of_another_key_covers_the_approximate_one_it_sits_in()
    -> Result<(), Box<dyn std::error::Error>> {
        // The two tiers disagreed about the key: the extractor wrote
        // `path#name` and the indexer keyed the same definition by its SCIP
        // symbol. The identity test cannot see them as one row, so position is
        // the only thing left that can drop the approximate row - the precise
        // name token sits inside the declaration's range and spells the same
        // simple name.
        let project = crate::replen_graph::ProjectKey::parse("core")?;
        let occurrence = crate::replen_graph::ScipOccurrence::new(
            "scip-rust cargo . . open().",
            "a.rs",
            crate::replen_graph::Range::point(1, 3),
        )?;
        let approximate = Definition::new(
            &project,
            "a.rs#open",
            "open",
            crate::replen_graph::SymbolKind::Function,
            "a.rs",
            crate::replen_graph::Range::new(1, 0, 3, 1)?,
        )?;
        let precise = Definition::new(
            &project,
            "scip-rust cargo . . open().",
            "open",
            crate::replen_graph::SymbolKind::Function,
            "a.rs",
            crate::replen_graph::Range::point(1, 3),
        )?
        .precise(&occurrence);
        assert_ne!(precise.key(), approximate.key(), "the identity must differ");
        assert_eq!(precise.simple(), approximate.simple());
        assert!(approximate.contains(&precise), "the token must sit inside");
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
    fn a_precise_definition_of_the_same_name_outside_the_range_does_not_cover_it()
    -> Result<(), Box<dyn std::error::Error>> {
        // Same project, same file, same simple name, different key - and the
        // token is past the end of the declaration. Two `open` functions in one
        // file are two definitions, so the approximate row must survive.
        let project = crate::replen_graph::ProjectKey::parse("core")?;
        let occurrence = crate::replen_graph::ScipOccurrence::new(
            "scip-rust cargo . . open().",
            "a.rs",
            crate::replen_graph::Range::point(9, 3),
        )?;
        let approximate = Definition::new(
            &project,
            "a.rs#open",
            "open",
            crate::replen_graph::SymbolKind::Function,
            "a.rs",
            crate::replen_graph::Range::new(1, 0, 3, 1)?,
        )?;
        let precise = Definition::new(
            &project,
            "scip-rust cargo . . open().",
            "open",
            crate::replen_graph::SymbolKind::Function,
            "a.rs",
            crate::replen_graph::Range::point(9, 3),
        )?
        .precise(&occurrence);
        assert!(
            !approximate.contains(&precise),
            "the token must sit outside"
        );
        let merged = merge(
            std::slice::from_ref(&precise),
            std::slice::from_ref(&approximate),
        );
        assert_eq!(merged.kept.len(), 2);
        assert_eq!(merged.dropped, [] as [Definition; 0]);
        assert!(merged.kept.contains(&precise));
        assert!(merged.kept.contains(&approximate));
        Ok(())
    }

    #[test]
    fn a_precise_definition_of_another_name_does_not_cover_the_declaration()
    -> Result<(), Box<dyn std::error::Error>> {
        // `open` is declared inside `impl Store`, so the precise token is inside
        // the approximate declaration - and it is a different definition. The
        // approximate row must survive, or the type would lose its row because
        // one of its methods was resolved.
        let project = crate::replen_graph::ProjectKey::parse("core")?;
        let occurrence = crate::replen_graph::ScipOccurrence::new(
            "scip-rust cargo . . open().",
            "a.rs",
            crate::replen_graph::Range::point(1, 3),
        )?;
        let store = Definition::new(
            &project,
            "a.rs#Store",
            "Store",
            crate::replen_graph::SymbolKind::Type,
            "a.rs",
            crate::replen_graph::Range::new(0, 0, 4, 1)?,
        )?;
        let open = Definition::new(
            &project,
            "a.rs#Store::open",
            "Store::open",
            crate::replen_graph::SymbolKind::Method,
            "a.rs",
            crate::replen_graph::Range::point(1, 3),
        )?
        .precise(&occurrence);
        let merged = merge(std::slice::from_ref(&open), std::slice::from_ref(&store));
        assert_eq!(merged.kept.len(), 2);
        assert_eq!(merged.dropped, [] as [Definition; 0]);
        assert!(merged.kept.contains(&store));
        assert!(merged.kept.contains(&open));
        Ok(())
    }
}
