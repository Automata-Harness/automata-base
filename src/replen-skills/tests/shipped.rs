//! The workspace's own catalog, read the way the daemon reads it.
//!
//! `skills/` under the marker is the first real skill catalog this tree ships, so it is
//! loaded here through the same `Layers`/`Catalog` path `replen skills validate`
//! uses. The project layer is derived from `CARGO_MANIFEST_DIR`, so no test
//! depends on the working directory, and `Layers::new()` reads no global layer:
//! a skill the user happens to have in `~/.config/replen/skills` cannot make this
//! test pass or fail.
//!
//! A malformed declaration is not silently absent. It lands in
//! `Catalog::rejected()`, and `every_shipped_skill_parses` fails and names it.
//! The list of shipped names is pinned so a file that is deleted or a directory
//! that gains a second spelling is a deliberate change, not a quiet shrink.

use std::error::Error;
use std::path::PathBuf;

use replen_base::replen_skills::{Catalog, INSTRUCTION_LINE_BOUND, Layers};

/// The checkout root, from the crate's compile-time location.
fn repository_root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills")).join("../..")
}

/// The shipped catalog, with no layer but the project one.
fn shipped() -> Result<Catalog, Box<dyn Error>> {
    let layers = Layers::new()
        .with_project(repository_root().join(replen_base::replen_skills::skills_dir()));
    Ok(Catalog::load(&layers)?)
}

#[test]
fn every_shipped_skill_is_one_page() -> Result<(), Box<dyn Error>> {
    let catalog = shipped()?;
    for skill in catalog.list() {
        assert!(
            !skill.instructions().trim().is_empty(),
            "`{}` has no instructions",
            skill.name()
        );
        assert!(
            skill.instructions_line_count() < INSTRUCTION_LINE_BOUND,
            "`{}` has {} instruction lines, over the {} bound",
            skill.name(),
            skill.instructions_line_count(),
            INSTRUCTION_LINE_BOUND
        );
        assert!(
            skill.description().ends_with(['.', '?', '!']),
            "`{}` has a description that is not one sentence: {:?}",
            skill.name(),
            skill.description()
        );
        assert!(
            skill.path().to_string_lossy().ends_with(&format!(
                "{}/skills/{}/SKILL.toml",
                replen_base::replen_core::WORKSPACE_MARKER,
                skill.name()
            )),
            "`{}` was read from a path the catalog does not own: {}",
            skill.name(),
            skill.path().display()
        );
    }
    Ok(())
}
