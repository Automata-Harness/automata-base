//! Shared wiring for the routing integration tests.
//!
//!
//! The catalogue every test starts from is the owner's rule in data form -
//! `synthetic` approved first, `refuseless` second, nothing else - because the
//! property under test is that the rule survives a 429 and a dropped connection.

use std::collections::BTreeMap;

use replen_base::replen_config::CostTier;
use replen_base::replen_routing::{Catalog, Entry};

/// The approved default's provider.
pub const FIRST: &str = "synthetic";
/// The approved fallback's provider.
pub const SECOND: &str = "refuseless";
/// The model the first provider is asked for.
pub const FIRST_MODEL: &str = "fixture-primary";
/// The model the second provider is asked for.
pub const SECOND_MODEL: &str = "fixture-fallback";

// --------------------------------------------------------------- the catalog

/// An entry for a model on `provider`, good for everything a test asks.
///
/// # Errors
///
/// Returns the model entry refusal from the entry constructor.
pub fn entry(provider: &str, model: &str) -> Result<Entry, Box<dyn std::error::Error>> {
    Ok(Entry::new(
        model,
        replen_base::replen_routing::ModelFacts {
            provider: provider.to_owned(),
            model: model.to_owned(),
            context: 200_000,
            cost: CostTier::Standard,
            languages: vec![String::from("rust")],
            vision: true,
            max_size: 6,
        },
    )?)
}

/// The owner's rule as a catalogue: `synthetic` first, `refuseless` second, and
/// one role that may use both.
///
/// # Errors
///
/// Returns the refusal from the entry or catalogue constructors.
pub fn catalog() -> Result<Catalog, Box<dyn std::error::Error>> {
    let mut models = BTreeMap::new();
    models.insert(String::from(FIRST_MODEL), entry(FIRST, FIRST_MODEL)?);
    models.insert(String::from(SECOND_MODEL), entry(SECOND, SECOND_MODEL)?);
    let mut roles = BTreeMap::new();
    roles.insert(
        String::from("implementation"),
        vec![String::from(FIRST_MODEL), String::from(SECOND_MODEL)],
    );
    Ok(Catalog::new(
        vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    ))
}
