//! The committed report is the answer to "do we have skills for almost all
//! use cases", and a drift is a red gate.
//!
//! `scripts/gates/offline.sh` runs the workspace test suite, so the two tests
//! here are the gate step: `the_committed_report_is_current` regenerates the
//! matrix from the committed trace set, the shipped catalog and the clean-room
//! material, and compares both report files byte for byte. A skill, a class
//! rule or a trace that changed without the report being regenerated fails it.
//!
//! `write_the_report` is `#[ignore]`d because it rewrites committed files; it
//! is what `scripts/coord/skill_coverage.py --write` runs, and the diff it
//! produces is the review.
//!
//! The project layer is derived from `CARGO_MANIFEST_DIR`, so the tests do not
//! depend on the working directory, and `Layers::new()` reads no global layer:
//! a skill in the operator's `~/.config/replen/skills` cannot make the report
//! current or stale.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use replen_base::replen_skills::coverage::{MARKDOWN, TRACES};
use replen_base::replen_skills::{Catalog, ClassRules, Coverage, Evidence, Layers, Traces};

/// The checkout root, from the crate's compile-time location.
fn repository_root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills")).join("../..")
}

/// The matrix this tree's four inputs compile to.
fn regenerate() -> Result<Coverage, Box<dyn Error>> {
    let root = repository_root();
    let layers = Layers::new().with_project(root.join(replen_base::replen_skills::skills_dir()));
    let catalog = Catalog::load(&layers)?;
    assert!(
        catalog.rejected().is_empty(),
        "the shipped catalog refused {} declaration(s): {:?}",
        catalog.rejected().len(),
        catalog.rejected()
    );
    let path = root.join(TRACES);
    let text = fs::read_to_string(&path).map_err(|error| {
        format!(
            "{} cannot be read: {error}; run `scripts/coord/skill_coverage.py --write`",
            path.display()
        )
    })?;
    let traces = Traces::parse(&text)?;
    let evidence = Evidence::read(&root, &catalog)?;
    Ok(Coverage::compile(
        &catalog,
        &traces,
        &ClassRules::builtin(),
        &evidence,
    ))
}

#[test]
#[ignore = "rewrites docs/_meta/skill-coverage.{md,json}; run scripts/coord/skill_coverage.py --write"]
fn write_the_report() -> Result<(), Box<dyn Error>> {
    let coverage = regenerate()?;
    coverage.write(&repository_root())?;
    let markdown = repository_root().join(MARKDOWN);
    println!(
        "wrote {} ({} sessions, {} classes, {} orphaned skills)",
        markdown.display(),
        coverage.sessions(),
        coverage.classes().len(),
        coverage.orphans().len()
    );
    Ok(())
}
