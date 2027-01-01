//! The scope ladder, ambiguity, and the cross-project rule.
//!
//! Each test builds the smallest workspace that makes one property visible.
//! The two properties a reviewer will look for are named for what they assert:
//! `a_cross_project_path_dep_...` resolves only in the declared direction, and
//! an ambiguous name produces a candidate list rather than a choice.

#[path = "support/graph.rs"]
mod graph;
mod support;

use std::error::Error;

use graph::{definition, edge_lines, reference};
use replen_base::replen_graph::ApproximateConfidence;
use replen_base::replen_resolve::{Declared, Imports, Resolution, Resolver, Scope, Table};
use support::project;

#[test]
fn a_reference_in_the_same_file_resolves() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let open = definition(&core, "src/a.rs", "open", 4)?;
    let table = Table::new([run.clone(), open.clone()]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.target(), Some(open.symbol_ref()));
    assert_eq!(resolution.scope(), Some(Scope::SameFile));
    assert_eq!(resolution.confidence(), ApproximateConfidence::Resolved);
    Ok(())
}

#[test]
fn a_name_in_the_same_module_is_heuristic_without_an_import() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let open = definition(&core, "src/b.rs", "open", 0)?;
    let table = Table::new([run.clone(), open.clone()]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.target(), Some(open.symbol_ref()));
    assert_eq!(resolution.scope(), Some(Scope::SameModule));
    assert_eq!(resolution.confidence(), ApproximateConfidence::Heuristic);
    Ok(())
}

#[test]
fn a_name_in_another_module_of_the_project_is_heuristic() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let open = definition(&core, "lib/b.rs", "open", 0)?;
    let table = Table::new([run.clone(), open]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.scope(), Some(Scope::SameProject));
    assert_eq!(resolution.confidence(), ApproximateConfidence::Heuristic);
    Ok(())
}

#[test]
fn an_imported_file_resolves_and_says_the_import_did_it() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let open = definition(&core, "lib/b.rs", "open", 0)?;
    let table = Table::new([run.clone(), open.clone()]);
    let declared = Declared::default();
    let mut imports = Imports::new();
    imports.add(&core, "src/a.rs", "lib/b.rs");
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.target(), Some(open.symbol_ref()));
    assert_eq!(resolution.confidence(), ApproximateConfidence::Resolved);

    let answer = resolver.resolve_all(&[reference(&run, "open", "src/a.rs", 6)?]);
    let edge = answer.edges.first().ok_or("no edge was drawn")?;
    assert_eq!(
        edge.provenance(),
        replen_base::replen_graph::Provenance::Import
    );
    Ok(())
}

#[test]
fn a_cross_project_path_dep_resolves_in_the_declared_direction_only() -> Result<(), Box<dyn Error>>
{
    let core = project("core")?;
    let app = project("app")?;
    let run = definition(&core, "src/main.rs", "run", 0)?;
    let open = definition(&app, "src/lib.rs", "open", 0)?;
    let table = Table::new([run.clone(), open.clone()]);
    let mut declared = Declared::new();
    // `core` declares `app`, and only in that direction.
    declared.declare(&core, [app]);
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let forward = resolver.resolve(&reference(&run, "open", "src/main.rs", 3)?);
    assert_eq!(forward.target(), Some(open.symbol_ref()));
    assert_eq!(forward.scope(), Some(Scope::Declared));
    assert_eq!(forward.confidence(), ApproximateConfidence::Resolved);

    let backward = resolver.resolve(&reference(&open, "run", "src/lib.rs", 3)?);
    assert_eq!(
        backward,
        Resolution::Unresolved {
            name: String::from("run")
        },
        "a declaration is not symmetric"
    );
    assert!(
        backward.candidates().is_empty(),
        "an undeclared project must not even contribute a candidate"
    );
    Ok(())
}

#[test]
fn a_cross_project_path_dep_that_is_not_declared_is_never_resolved() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let app = project("app")?;
    let web = project("web")?;
    let run = definition(&core, "src/main.rs", "run", 0)?;
    let open = definition(&app, "src/lib.rs", "open", 0)?;
    let also = definition(&web, "src/lib.rs", "open", 0)?;
    let table = Table::new([run.clone(), open, also]);
    let declared = Declared::new();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let reference = reference(&run, "open", "src/main.rs", 3)?;
    let resolution = resolver.resolve(&reference);
    assert_eq!(
        resolution,
        Resolution::Unresolved {
            name: String::from("open")
        }
    );
    // The names match in two projects and neither is declared, so there is no
    // edge and no candidate list either: an unrelated project is not a
    // candidate, it is out of scope.
    let answer = resolver.resolve_all(&[reference]);
    assert_eq!(answer.edges, [] as [replen_base::replen_graph::Edge; 0]);
    assert_eq!(
        answer.ambiguous,
        [] as [replen_base::replen_resolve::Ambiguity; 0]
    );
    assert_eq!(answer.unresolved.len(), 1);
    Ok(())
}

#[test]
fn a_declared_dependency_does_not_admit_a_third_project() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let app = project("app")?;
    let web = project("web")?;
    let run = definition(&core, "src/main.rs", "run", 0)?;
    let open = definition(&app, "src/lib.rs", "open", 0)?;
    let also = definition(&web, "src/lib.rs", "open", 0)?;
    let table = Table::new([run.clone(), open.clone(), also]);
    let mut declared = Declared::new();
    declared.declare(&core, [app]);
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    // `web` also defines `open`, and `core` does not declare it, so the answer
    // is unique rather than ambiguous: the undeclared project is not in scope.
    let resolution = resolver.resolve(&reference(&run, "open", "src/main.rs", 3)?);
    assert_eq!(resolution.target(), Some(open.symbol_ref()));
    assert_eq!(resolution.candidates(), []);
    Ok(())
}

#[test]
fn an_ambiguous_name_yields_candidates_not_a_choice() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let first = definition(&core, "src/b.rs", "Store::open", 0)?;
    let second = definition(&core, "src/c.rs", "Cache::open", 0)?;
    let table = Table::new([run.clone(), first.clone(), second.clone()]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let reference = reference(&run, "open", "src/a.rs", 6)?;
    let resolution = resolver.resolve(&reference);
    match &resolution {
        Resolution::Ambiguous {
            name,
            scope,
            candidates,
        } => {
            assert_eq!(name, "open");
            assert_eq!(*scope, Scope::SameModule);
            assert_eq!(
                candidates,
                &[first.symbol_ref().clone(), second.symbol_ref().clone()],
                "the candidates are listed in identity order, not chosen from"
            );
        }
        other => return Err(format!("expected an ambiguity, got {other:?}").into()),
    }
    assert_eq!(resolution.confidence(), ApproximateConfidence::Unresolved);
    assert!(resolution.target().is_none());

    let answer = resolver.resolve_all(&[reference]);
    assert_eq!(
        answer.edges,
        [] as [replen_base::replen_graph::Edge; 0],
        "an ambiguity must not become an edge"
    );
    assert_eq!(answer.ambiguous.len(), 1);
    Ok(())
}

#[test]
fn an_import_narrows_an_ambiguous_name_to_one() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let first = definition(&core, "src/b.rs", "Store::open", 0)?;
    let second = definition(&core, "src/c.rs", "Cache::open", 0)?;
    let table = Table::new([run.clone(), first, second.clone()]);
    let declared = Declared::default();
    let mut imports = Imports::new();
    imports.add(&core, "src/a.rs", "src/c.rs");
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.target(), Some(second.symbol_ref()));
    assert_eq!(resolution.confidence(), ApproximateConfidence::Resolved);
    Ok(())
}

#[test]
fn an_ambiguity_in_a_nearer_scope_does_not_fall_through_to_a_farther_one()
-> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let first = definition(&core, "src/a.rs", "Store::open", 4)?;
    let second = definition(&core, "src/a.rs", "Cache::open", 8)?;
    // A unique `open` one scope out, and even imported: the file's own
    // ambiguity is the answer, because the search stops at the scope that
    // holds the name.
    let elsewhere = definition(&core, "lib/b.rs", "open", 0)?;
    let table = Table::new([run.clone(), first, second, elsewhere]);
    let declared = Declared::default();
    let mut imports = Imports::new();
    imports.add(&core, "src/a.rs", "lib/b.rs");
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 12)?);
    assert_eq!(resolution.scope(), Some(Scope::SameFile));
    assert_eq!(resolution.candidates().len(), 2);
    assert!(resolution.target().is_none());
    Ok(())
}

#[test]
fn an_ambiguous_name_across_two_declared_dependencies_stays_ambiguous() -> Result<(), Box<dyn Error>>
{
    let core = project("core")?;
    let app = project("app")?;
    let web = project("web")?;
    let run = definition(&core, "src/main.rs", "run", 0)?;
    let first = definition(&app, "src/lib.rs", "open", 0)?;
    let second = definition(&web, "src/lib.rs", "open", 0)?;
    let table = Table::new([run.clone(), first.clone(), second.clone()]);
    let mut declared = Declared::new();
    declared.declare(&core, [app, web]);
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let resolution = resolver.resolve(&reference(&run, "open", "src/main.rs", 3)?);
    assert_eq!(resolution.scope(), Some(Scope::Declared));
    assert_eq!(
        resolution.candidates(),
        &[first.symbol_ref().clone(), second.symbol_ref().clone()]
    );
    Ok(())
}

#[test]
fn a_reference_inside_a_symbol_the_table_does_not_hold_draws_no_edge() -> Result<(), Box<dyn Error>>
{
    let core = project("core")?;
    let ghost = definition(&core, "src/a.rs", "ghost", 0)?;
    let open = definition(&core, "src/a.rs", "open", 4)?;
    let table = Table::new([open]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let answer = resolver.resolve_all(&[reference(&ghost, "open", "src/a.rs", 6)?]);
    assert_eq!(answer.edges, [] as [replen_base::replen_graph::Edge; 0]);
    assert_eq!(answer.unattributed.len(), 1);
    Ok(())
}

#[test]
fn resolution_is_deterministic_across_runs_and_input_orders() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let app = project("app")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let local = definition(&core, "src/a.rs", "open", 4)?;
    let module = definition(&core, "src/b.rs", "close", 0)?;
    let project_wide = definition(&core, "lib/c.rs", "flush", 0)?;
    let other = definition(&app, "src/lib.rs", "serve", 0)?;
    let ambiguous_first = definition(&core, "src/d.rs", "Store::read", 0)?;
    let ambiguous_second = definition(&core, "src/e.rs", "Cache::read", 0)?;

    let definitions = vec![
        run.clone(),
        local,
        module,
        project_wide,
        other,
        ambiguous_first,
        ambiguous_second,
    ];
    let references = vec![
        reference(&run, "open", "src/a.rs", 10)?,
        reference(&run, "close", "src/a.rs", 11)?,
        reference(&run, "flush", "src/a.rs", 12)?,
        reference(&run, "serve", "src/a.rs", 13)?,
        reference(&run, "read", "src/a.rs", 14)?,
        reference(&run, "nothing", "src/a.rs", 15)?,
    ];

    let mut declared = Declared::new();
    declared.declare(&core, [app]);
    let imports = Imports::default();

    let forwards = Table::new(definitions.clone());
    let backwards = Table::new(definitions.into_iter().rev());
    let first = Resolver::new(&forwards, &declared, &imports).resolve_all(&references);
    let second = Resolver::new(&forwards, &declared, &imports).resolve_all(&references);
    let reversed_table = Resolver::new(&backwards, &declared, &imports).resolve_all(&references);
    let mut reversed_input: Vec<_> = references;
    reversed_input.reverse();
    let reversed_references =
        Resolver::new(&forwards, &declared, &imports).resolve_all(&reversed_input);

    // The same run twice, the same table built in another order, and the same
    // references handed over backwards: one answer.
    assert_eq!(edge_lines(&first.edges), edge_lines(&second.edges));
    assert_eq!(edge_lines(&first.edges), edge_lines(&reversed_table.edges));
    assert_eq!(
        edge_lines(&first.edges),
        edge_lines(&reversed_references.edges)
    );
    assert_eq!(first.ambiguous, second.ambiguous);
    assert_eq!(first.ambiguous, reversed_table.ambiguous);
    assert_eq!(first.ambiguous, reversed_references.ambiguous);
    assert_eq!(first.unresolved, reversed_references.unresolved);

    // And the answer is the one the ladder promises: four edges (same file,
    // module, project, declared dependency), one ambiguity, one unresolved.
    let counts = first.counts();
    assert_eq!(counts.ambiguous, 1);
    assert_eq!(counts.unresolved, 1);
    assert_eq!(counts.resolved + counts.heuristic, 4);
    Ok(())
}

#[test]
fn a_table_without_the_reference_target_leaves_it_unresolved() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let table = Table::new([run.clone()]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);

    let answer = resolver.resolve_all(&[reference(&run, "open", "src/a.rs", 6)?]);
    assert_eq!(answer.edges, [] as [replen_base::replen_graph::Edge; 0]);
    assert_eq!(answer.unresolved.len(), 1);
    assert_eq!(answer.counts().unresolved, 1);
    Ok(())
}

#[test]
fn a_definition_whose_identity_the_graph_already_holds_is_not_a_candidate_twice()
-> Result<(), Box<dyn Error>> {
    // Two rows with one `(project, key)` cannot both be written, so the table
    // holds one; a duplicate would otherwise turn every reference to it into a
    // false ambiguity.
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let open = definition(&core, "src/a.rs", "open", 4)?;
    let table = Table::new([run.clone(), open.clone(), open.clone()]);
    assert_eq!(table.len(), 2);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);
    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.target(), Some(open.symbol_ref()));
    Ok(())
}

#[test]
fn a_definition_list_is_not_resolved_by_a_name_it_does_not_hold() -> Result<(), Box<dyn Error>> {
    let core = project("core")?;
    let run = definition(&core, "src/a.rs", "run", 0)?;
    let table = Table::new([run.clone()]);
    let declared = Declared::default();
    let imports = Imports::default();
    let resolver = Resolver::new(&table, &declared, &imports);
    let resolution = resolver.resolve(&reference(&run, "open", "src/a.rs", 6)?);
    assert_eq!(resolution.confidence(), ApproximateConfidence::Unresolved);
    assert!(resolution.scope().is_none());
    Ok(())
}
