//! The workspace's own registry file, read the way the daemon reads it.
//!
//! `labels.toml` under the marker is the first real example of the format, so it
//! is read from the checkout at run time: a syntax error in the file breaks this
//! crate's tests, and the path is built from the marker constant rather than
//! spelled again.

use replen_base::replen_labels::{Entry, Key, Registry, Status, format};

/// The registry this workspace ships, read from the checkout under the marker.
fn shipped() -> Result<Registry, replen_base::replen_labels::LabelError> {
    let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-labels"))
        .join("..")
        .join("..")
        .join(replen_base::replen_labels::WORKSPACE_MARKER)
        .join("labels.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => panic!("{} must be readable: {error}", path.display()),
    };
    format::load(&text)
}

#[test]
fn the_shipped_registry_loads() -> Result<(), replen_base::replen_labels::LabelError> {
    let registry = shipped()?;
    assert!(!registry.is_empty());
    assert_eq!(registry.len(), registry.entries().count());

    // Every key the vocabulary declares has at least one term, so no layer is
    // declared in code and empty in the file.
    for key in Key::ALL {
        assert!(
            !registry.candidates(*key).is_empty(),
            "`{key}` has no assignable term under the marker"
        );
    }

    // Every canonical term has earned it.
    for entry in registry.entries() {
        if entry.status() == Status::Canonical {
            assert!(
                entry
                    .definition()
                    .is_some_and(|text| !text.trim().is_empty()),
                "{entry:?} is canonical with no definition"
            );
            assert!(
                entry.examples().len() >= replen_base::replen_labels::EXAMPLES_REQUIRED,
                "{entry:?} is canonical with too few examples"
            );
        }
        assert!(
            entry.definition().is_some(),
            "{entry:?} has no definition, so nothing downstream can say what it means"
        );
    }
    Ok(())
}

#[test]
fn the_shipped_registry_round_trips() -> Result<(), replen_base::replen_labels::LabelError> {
    let first = format::render(&shipped()?);
    let second = format::render(&format::load(&first)?);
    assert_eq!(first, second, "rendering is not a fixed point");
    Ok(())
}

#[test]
fn the_shipped_registry_names_its_three_layers()
-> Result<(), replen_base::replen_labels::LabelError> {
    let registry = shipped()?;
    let layers: Vec<replen_base::replen_labels::Layer> = Key::ALL
        .iter()
        .filter(|key| !registry.candidates(**key).is_empty())
        .map(|key| key.layer())
        .collect();
    for layer in [
        replen_base::replen_labels::Layer::Core,
        replen_base::replen_labels::Layer::Curated,
        replen_base::replen_labels::Layer::Open,
    ] {
        assert!(layers.contains(&layer), "the file declares no {layer} term");
    }

    // A core term is owned by the system, and no term is owned by a model.
    for entry in registry.entries() {
        if entry.layer() == replen_base::replen_labels::Layer::Core {
            assert_eq!(
                entry.owner(),
                &replen_base::replen_labels::Owner::System,
                "{entry:?}"
            );
        }
        assert!(
            !entry.owner().tag().starts_with("model:"),
            "{entry:?} is owned by a model"
        );
    }
    Ok(())
}

#[test]
fn every_shipped_facet_is_unnameable_by_a_model()
-> Result<(), replen_base::replen_labels::LabelError> {
    let registry = shipped()?;
    for facet in replen_base::replen_labels::Facet::ALL {
        // The file declares the facet's values, and a model cannot name the
        // facet to assign one.
        let values: Vec<&Entry> = registry
            .candidates(Key::Facet(*facet))
            .into_iter()
            .collect();
        assert!(!values.is_empty(), "`{facet}` has no value in the file");
        for entry in values {
            let text = entry.name().to_string();
            assert!(
                replen_base::replen_labels::ModelChoice::parse(
                    &text,
                    replen_base::replen_labels::ModelScope::Project
                )
                .is_err(),
                "a model could name `{text}`"
            );
        }
    }
    Ok(())
}
