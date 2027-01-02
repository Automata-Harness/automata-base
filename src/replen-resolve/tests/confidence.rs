//! The lattice, asserted at the resolution level rather than in the abstract.
//!
//! `replen_graph` owns the third defence - the schema's
//! `CHECK (confidence <> 'exact' OR provenance = 'scip')` - and tests it in
//! `crates/replen-graph/tests/edges.rs`. This file tests the two defences that are
//! this crate's: the type it can spell, and the rule it applies. Every edge
//! produced here is `resolved` or `heuristic` with a `resolver` or `import`
//! provenance, and the ceiling a reference arrives with is never exceeded.

#[path = "support/graph.rs"]
mod graph;
mod support;

use std::error::Error;

use graph::{definition, edge_lines, reference};
use replen_base::replen_graph::{ApproximateConfidence, Confidence, Provenance};
use replen_base::replen_resolve::{
    ALL, Declared, Imports, Reference, Resolver, Table, rank, within,
};
use support::project;

/// A workspace with one reference of each shape the resolver can meet.
///
/// The point of the battery is that "never upgraded" is asserted over every
/// path, not over the one path that is easy to reason about: a same-file
/// reference (the rule says `resolved`), an imported one (also `resolved`), a
/// name-only one (`heuristic`), a cross-project one (declared), an ambiguous one
/// (no edge) and a missing one (no edge).
struct Battery {
    table: Table,
    declared: Declared,
    imports: Imports,
}

impl Battery {
    fn build() -> Result<Self, Box<dyn Error>> {
        let core = project("core")?;
        let app = project("app")?;
        let run = definition(&core, "src/a.rs", "run", 0)?;
        let local = definition(&core, "src/a.rs", "open", 4)?;
        let imported = definition(&core, "lib/b.rs", "close", 0)?;
        let named = definition(&core, "lib/c.rs", "flush", 0)?;
        let remote = definition(&app, "src/lib.rs", "serve", 0)?;
        let ambiguous_first = definition(&core, "src/d.rs", "Store::read", 0)?;
        let ambiguous_second = definition(&core, "src/e.rs", "Cache::read", 0)?;

        let table = Table::new([
            run,
            local,
            imported,
            named,
            remote,
            ambiguous_first,
            ambiguous_second,
        ]);
        let mut declared = Declared::new();
        declared.declare(&core, [app]);
        let mut imports = Imports::new();
        imports.add(&core, "src/a.rs", "lib/b.rs");
        Ok(Self {
            table,
            declared,
            imports,
        })
    }

    fn references() -> Result<Vec<Reference>, Box<dyn Error>> {
        let core = project("core")?;
        let run = definition(&core, "src/a.rs", "run", 0)?;
        Ok(vec![
            reference(&run, "open", "src/a.rs", 10)?,
            reference(&run, "close", "src/a.rs", 11)?,
            reference(&run, "flush", "src/a.rs", 12)?,
            reference(&run, "serve", "src/a.rs", 13)?,
            reference(&run, "read", "src/a.rs", 14)?,
            reference(&run, "nothing", "src/a.rs", 15)?,
        ])
    }
}

#[test]
fn confidence_never_upgraded_by_any_path() -> Result<(), Box<dyn Error>> {
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);

    for ceiling in ALL {
        for reference in Battery::references()? {
            let capped = reference.capped(ceiling);
            assert_eq!(capped.ceiling(), ceiling, "the cap did not apply");

            let resolution = resolver.resolve(&capped);
            assert!(
                within(resolution.confidence(), ceiling),
                "{} resolved at {}, above its ceiling of {ceiling}",
                capped.name(),
                resolution.confidence()
            );
            assert!(
                rank(resolution.confidence()) <= rank(ceiling),
                "the ladder disagrees with `within`"
            );

            // And the same answer through the edge the pass draws, so the cap
            // is not lost between a resolution and the row a caller writes.
            let answer = resolver.resolve_all(std::slice::from_ref(&capped));
            for edge in &answer.edges {
                assert_eq!(
                    edge.confidence(),
                    resolution.confidence().confidence(),
                    "the edge and the resolution disagree about the confidence"
                );
                assert!(
                    rank_confidence(edge.confidence()) <= rank(ceiling),
                    "an edge at {} exceeded a ceiling of {ceiling}",
                    edge.confidence()
                );
                assert_ne!(
                    edge.confidence(),
                    Confidence::Exact,
                    "an edge came back exact, and only SCIP may say that"
                );
                assert!(
                    matches!(edge.provenance(), Provenance::Resolver | Provenance::Import),
                    "an edge carries provenance {}, which is not a resolver's",
                    edge.provenance()
                );
            }
            if ceiling == ApproximateConfidence::Unresolved {
                assert_eq!(
                    answer.edges,
                    [] as [replen_base::replen_graph::Edge; 0],
                    "a reference capped at unresolved still produced an edge"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_heuristic_edge_is_never_reported_as_exact() -> Result<(), Box<dyn Error>> {
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;

    // `flush` is in another module of the same project with no import: a name
    // match and nothing else.
    let answer = resolver.resolve_all(&[reference(&run, "flush", "src/a.rs", 12)?]);
    let edge = answer.edges.first().ok_or("no edge was drawn")?;
    assert_eq!(edge.confidence(), Confidence::Heuristic);
    assert_ne!(edge.confidence(), Confidence::Exact);
    assert_eq!(edge.provenance(), Provenance::Resolver);
    Ok(())
}

#[test]
fn a_ceiling_of_heuristic_keeps_a_same_file_edge_heuristic() -> Result<(), Box<dyn Error>> {
    // The rule would say `resolved` - the name is unique in the file the
    // reference is written in. The producer said `heuristic`, and a producer's
    // ceiling is not overruled by a rule.
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;

    let uncapped = resolver.resolve(&reference(&run, "open", "src/a.rs", 10)?);
    assert_eq!(uncapped.confidence(), ApproximateConfidence::Resolved);

    let capped = reference(&run, "open", "src/a.rs", 10)?.capped(ApproximateConfidence::Heuristic);
    let resolution = resolver.resolve(&capped);
    assert_eq!(resolution.confidence(), ApproximateConfidence::Heuristic);
    assert_ne!(resolution.confidence(), uncapped.confidence());
    Ok(())
}

#[test]
fn a_ceiling_of_unresolved_produces_no_edge_at_all() -> Result<(), Box<dyn Error>> {
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;

    let capped = reference(&run, "open", "src/a.rs", 10)?.capped(ApproximateConfidence::Unresolved);
    let answer = resolver.resolve_all(&[capped]);
    assert_eq!(answer.edges, [] as [replen_base::replen_graph::Edge; 0]);
    assert_eq!(answer.unresolved.len(), 1);
    assert_eq!(answer.counts().unresolved, 1);
    Ok(())
}

#[test]
fn the_meet_is_the_same_rule_the_pass_uses() -> Result<(), Box<dyn Error>> {
    // The claim "confidence only moves down" is one function. This asserts the
    // pass agrees with it for every rung, rather than re-deriving a second
    // combination rule somewhere in the resolver.
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;

    for ceiling in ALL {
        let capped = reference(&run, "open", "src/a.rs", 10)?.capped(ceiling);
        let expected = replen_base::replen_resolve::meet(ceiling, ApproximateConfidence::Resolved);
        assert_eq!(resolver.resolve(&capped).confidence(), expected);
    }
    Ok(())
}

#[test]
fn every_edge_of_the_battery_is_one_of_two_provenances() -> Result<(), Box<dyn Error>> {
    let battery = Battery::build()?;
    let resolver = Resolver::new(&battery.table, &battery.declared, &battery.imports);
    let answer = resolver.resolve_all(&Battery::references()?);
    assert_eq!(answer.edges.len(), 4);
    for line in edge_lines(&answer.edges) {
        assert!(
            line.contains(" resolved resolver ")
                || line.contains(" resolved import ")
                || line.contains(" heuristic resolver ")
                || line.contains(" heuristic import "),
            "unexpected edge: {line}"
        );
    }
    Ok(())
}

/// The rank of a graph confidence, which is not the rank of an approximate one.
const fn rank_confidence(confidence: Confidence) -> u8 {
    match confidence {
        Confidence::Exact => 3,
        Confidence::Resolved => 2,
        Confidence::Heuristic => 1,
        Confidence::Unresolved => 0,
    }
}

#[test]
fn the_graph_confidence_ladder_matches_the_crates() {
    // Two tables of one order. `rank_confidence` is this file's, and the
    // crate's `rank` must agree with it rung for rung, or a ceiling check and a
    // reported confidence would be comparing different ladders.
    assert_eq!(
        rank_confidence(Confidence::Resolved),
        rank(ApproximateConfidence::Resolved)
    );
    assert_eq!(
        rank_confidence(Confidence::Heuristic),
        rank(ApproximateConfidence::Heuristic)
    );
    assert_eq!(
        rank_confidence(Confidence::Unresolved),
        rank(ApproximateConfidence::Unresolved)
    );
    assert!(rank_confidence(Confidence::Exact) > rank_confidence(Confidence::Resolved));
}
