//! The golden outlines: one committed file per fixture, and a diff is a failure.
//!
//! # Why a golden and not an assertion
//!
//! A test that asserts "there are nine symbols and one is called `add`" passes
//! for the wrong nine symbols. The outline is the extractor's whole answer for a
//! file, and the useful question is not whether one field is right but whether
//! the answer changed. So the answer is committed, and a change to it is a diff
//! a reviewer reads.
//!
//! A grammar bump changes the answer for every fixture, which is exactly why it
//! must be a deliberate commit rather than a silent one: `regenerate` rewrites
//! the goldens, and the diff is the review.
//!
//! # What the golden pins
//!
//! Every line carries the graph range *and* the byte span, so the conversion
//! between them is pinned too, not trusted.

#[path = "common/fixtures.rs"]
mod fixtures;
#[path = "common/tests_dir.rs"]
mod tests_dir;

use replen_base::replen_extract::{Language, extract};
use replen_base::replen_graph::{ApproximateConfidence, Confidence, Provenance};

fn golden_path(fixture: &fixtures::Fixture) -> std::path::PathBuf {
    let name = fixture.path.rsplit('/').next().unwrap_or(&fixture.path);
    let stem = name.split('.').next().unwrap_or(name);
    tests_dir::tests_dir()
        .join("golden")
        .join(fixture.language.name())
        .join(format!("{stem}.outline"))
}

#[test]
fn outlines_match_golden() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = fixtures::fixtures()?;
    assert!(
        fixtures.len() >= Language::ALL.len(),
        "every language needs a fixture, found {}",
        fixtures.len()
    );
    for fixture in &fixtures {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        let golden = std::fs::read_to_string(golden_path(fixture)).map_err(|error| {
            format!(
                "{} has no golden at {}: {error}",
                fixture.path,
                golden_path(fixture).display()
            )
        })?;
        assert_eq!(
            outline.render(),
            golden,
            "{} does not match its golden; run `cargo test -p replen-extract -- --ignored regenerate` \
             and review the diff",
            fixture.path
        );
    }
    Ok(())
}

#[test]
fn every_language_has_a_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = fixtures::fixtures()?;
    for language in Language::ALL {
        assert!(
            fixtures.iter().any(|fixture| fixture.language == *language),
            "{} has no fixture",
            language.name()
        );
    }
    Ok(())
}

#[test]
fn every_fixture_is_clean_unless_it_is_named_broken() -> Result<(), Box<dyn std::error::Error>> {
    for fixture in fixtures::fixtures()? {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        let expected_to_be_broken = fixture.path.contains("broken");
        assert_eq!(
            outline.errors > 0,
            expected_to_be_broken,
            "{} has {} syntax errors",
            fixture.path,
            outline.errors
        );
    }
    Ok(())
}

#[test]
fn no_extractor_emits_exact() -> Result<(), Box<dyn std::error::Error>> {
    let project = replen_base::replen_graph::ProjectKey::parse("extract")?;
    let mut edges = 0;
    for fixture in fixtures::fixtures()? {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        let drafts = outline.drafts(&project)?;
        for edge in &drafts.edges {
            edges += 1;
            assert_ne!(
                edge.confidence(),
                Confidence::Exact,
                "{} produced an exact edge",
                fixture.path
            );
            assert_eq!(edge.provenance(), Provenance::TreeSitter);
            assert!(matches!(
                edge.confidence(),
                Confidence::Heuristic | Confidence::Unresolved
            ));
        }
        assert_eq!(
            drafts.symbols.len(),
            outline.symbols.len(),
            "{} lost a symbol on the way to a draft",
            fixture.path
        );
    }
    assert!(edges > 0, "no fixture produced an edge to check");
    // The approximate confidence type cannot hold `exact` either; spelling the
    // three variants here is what keeps that true if the type ever grows.
    for confidence in [
        ApproximateConfidence::Resolved,
        ApproximateConfidence::Heuristic,
        ApproximateConfidence::Unresolved,
    ] {
        assert_ne!(confidence.confidence(), Confidence::Exact);
    }
    Ok(())
}

#[test]
fn a_sorted_outline_is_a_stable_outline() -> Result<(), Box<dyn std::error::Error>> {
    for fixture in fixtures::fixtures()? {
        let first = extract(fixture.language, &fixture.path, &fixture.source)?;
        let second = extract(fixture.language, &fixture.path, &fixture.source)?;
        assert_eq!(first, second, "{} is not deterministic", fixture.path);
        for pair in first.symbols.windows(2) {
            assert!(
                pair[0].span.start() <= pair[1].span.start(),
                "{} is not in document order",
                fixture.path
            );
        }
    }
    Ok(())
}

/// Rewrite every golden from the current extractor.
///
/// Ignored by default: a test that rewrites its own expectations passes no
/// matter what, so this is a tool a human runs and reviews rather than a test.
#[test]
#[ignore = "rewrites the committed goldens; run it and review the diff"]
fn regenerate() -> Result<(), Box<dyn std::error::Error>> {
    for fixture in fixtures::fixtures()? {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        let golden = golden_path(&fixture);
        if let Some(parent) = golden.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(golden_path(&fixture), outline.render())?;
        println!("wrote {}", golden_path(&fixture).display());
    }
    Ok(())
}
