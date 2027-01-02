//! The catalogue: the recorded shape of the suite.
//!
//! `evals/catalogue.txt` says which evals exist, in which tier, guarding which
//! component. The full-suite test above proves the evals pass; this file proves
//! the suite is the one the record says it is. Without it, deleting the eval
//! that fails would turn the suite green and nobody would see the diff.

use std::path::PathBuf;

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_catalogue_matches_the_recorded_file() -> Fallible {
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-evals"))
        .join("../../evals/catalogue.txt");
    let recorded = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let actual =
        replen_base::replen_evals::catalogue::render(&replen_base::replen_evals::suite::full());
    assert_eq!(
        actual,
        recorded,
        "the suite drifted from `{}`; update the eval and the catalogue in one commit",
        replen_base::replen_evals::catalogue::CATALOGUE_PATH
    );
    Ok(())
}

#[test]
fn every_eval_names_a_component_and_an_action() -> Fallible {
    let evals = replen_base::replen_evals::suite::full();
    if let Err(problems) = replen_base::replen_evals::suite::validate(&evals) {
        return Err(format!("the suite is invalid:\n{}", problems.join("\n")).into());
    }
    for eval in &evals {
        assert!(
            eval.component.starts_with("replen-"),
            "`{}` names `{}`, which is not a component",
            eval.id,
            eval.component
        );
        assert!(
            eval.scenario.asserts_an_action(),
            "`{}` asserts no action",
            eval.id
        );
    }
    Ok(())
}
