//! Routing is a pure function, and the choice it makes can be explained.
//!
//! The item's second property is that "the chosen model is explained rather
//! than merely returned", and the checklist's first line is that no model name
//! is hardcoded in a decision path. The tests here hold both:
//!
//! - the same catalogue and the same criteria produce byte-identical decisions
//!   and byte-identical reports, with no clock and no map iteration involved;
//! - the report names the chosen model, its rank, its fallback, and one line
//!   per rejected candidate with the reason it lost;
//! - precedence comes from the approved order, so a role that lists the
//!   fallback first still tries the approved default first;
//! - the catalogue is built from the configuration table, so a model name
//!   reaches a decision only by way of an operator's TOML.

mod support;

use std::collections::BTreeMap;

use replen_base::replen_config::{CostTier, EffectiveRouting, ModelRoute};
use replen_base::replen_routing::{Catalog, Criteria, Reason, RouteError};

use support::{FIRST, FIRST_MODEL, SECOND, SECOND_MODEL, catalog, entry};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The criteria every test routes.
fn criteria() -> Result<Criteria, RouteError> {
    Criteria::new("implementation", 3)
}

#[test]
fn the_same_criteria_and_catalogue_give_the_same_decision_twice() -> Fallible {
    let built = catalog()?;
    let first = built.route(&criteria()?);
    let second = built.route(&criteria()?);
    assert_eq!(first, second, "routing is not a pure function");
    assert_eq!(first.explain(), second.explain());
    assert_eq!(first.reason(), second.reason());

    // A second catalogue built from the same data routes identically, which is
    // what "no hash iteration" buys: a `HashMap` anywhere in the path would
    // make this fail on some runs and not others.
    let rebuilt = catalog()?;
    assert_eq!(first, rebuilt.route(&criteria()?));
    Ok(())
}

#[test]
fn the_approved_order_decides_precedence_not_the_role_order() -> Fallible {
    let mut models = BTreeMap::new();
    models.insert(String::from(FIRST_MODEL), entry(FIRST, FIRST_MODEL)?);
    models.insert(String::from(SECOND_MODEL), entry(SECOND, SECOND_MODEL)?);
    let mut roles = BTreeMap::new();
    // The role lists the fallback first, and the approved list overrules it.
    roles.insert(
        String::from("implementation"),
        vec![String::from(SECOND_MODEL), String::from(FIRST_MODEL)],
    );
    let catalog = Catalog::new(
        vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    );

    let decision = catalog.route(&criteria()?);
    let chain: Vec<&str> = decision
        .chain()
        .iter()
        .map(replen_base::replen_routing::Route::provider)
        .collect();
    assert_eq!(
        chain,
        [FIRST, SECOND],
        "the approved default must be tried first"
    );
    assert_eq!(
        decision
            .chosen()
            .map(replen_base::replen_routing::Route::provider_rank),
        Some(1)
    );
    Ok(())
}

#[test]
fn the_explanation_names_the_choice_the_fallback_and_every_rejection() -> Fallible {
    let mut models = BTreeMap::new();
    models.insert(String::from(FIRST_MODEL), entry(FIRST, FIRST_MODEL)?);
    models.insert(String::from(SECOND_MODEL), entry(SECOND, SECOND_MODEL)?);
    // A model on a provider nobody approved.
    models.insert(
        String::from("forbidden"),
        replen_base::replen_routing::Entry::new(
            "forbidden",
            replen_base::replen_routing::ModelFacts {
                provider: String::from("openrouter"),
                model: String::from("withdrawn-model"),
                context: 200_000,
                cost: CostTier::Low,
                languages: Vec::new(),
                vision: false,
                max_size: 6,
            },
        )?,
    );
    // A model whose context is too small for this work.
    models.insert(
        String::from("small"),
        replen_base::replen_routing::Entry::new(
            "small",
            replen_base::replen_routing::ModelFacts {
                provider: String::from(FIRST),
                model: String::from("small-model"),
                context: 32_000,
                cost: CostTier::Low,
                languages: Vec::new(),
                vision: false,
                max_size: 6,
            },
        )?,
    );
    let mut roles = BTreeMap::new();
    roles.insert(
        String::from("implementation"),
        vec![
            String::from(FIRST_MODEL),
            String::from("forbidden"),
            String::from("small"),
            String::from(SECOND_MODEL),
        ],
    );
    let catalog = Catalog::new(
        vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    );

    let decision = catalog.route(&criteria()?.with_context(200_000));
    let text = decision.explain();

    // The decision: which model, where it sits, and why.
    assert!(
        text.contains(&format!("chosen   {FIRST}/{FIRST_MODEL} (rank 1 of 2)")),
        "{text}"
    );
    assert!(
        text.contains(&format!("fallback {SECOND}/{SECOND_MODEL}")),
        "{text}"
    );
    assert!(
        text.contains("reason   `synthetic/fixture-primary`"),
        "{text}"
    );
    assert!(text.contains("approved rank 1"), "{text}");

    // The alternatives: one line each, with the reason each lost.
    assert!(
        text.contains("rejected forbidden [provider `openrouter` is not in the approved order]"),
        "{text}"
    );
    assert!(
        text.contains("rejected small [32000 tokens of context, and the work needs 200000]"),
        "{text}"
    );

    // And the reasons are readable as values, not only as prose.
    let reasons: Vec<&Reason> = decision
        .rejected()
        .iter()
        .map(replen_base::replen_routing::Rejection::reason)
        .collect();
    assert_eq!(
        reasons,
        [
            &Reason::ProviderNotApproved {
                provider: String::from("openrouter")
            },
            &Reason::ContextTooShort {
                needed: 200_000,
                available: 32_000
            },
        ]
    );
    Ok(())
}

#[test]
fn the_catalogue_is_built_from_the_configuration_table() -> Fallible {
    // The path an operator's TOML takes: `[routing]` becomes an
    // `EffectiveRouting`, which becomes a `Catalog`. No model name is written
    // anywhere but here, in the fixture.
    let mut models = BTreeMap::new();
    models.insert(
        String::from("primary"),
        ModelRoute {
            provider: Some(String::from(FIRST)),
            model: Some(String::from(FIRST_MODEL)),
            context: Some(200_000),
            cost: Some(CostTier::Standard),
            languages: Some(vec![String::from("rust")]),
            vision: Some(true),
            max_size: Some(6),
            price: None,
            efforts: None,
        },
    );
    models.insert(
        String::from("fallback"),
        ModelRoute {
            provider: Some(String::from(SECOND)),
            model: Some(String::from(SECOND_MODEL)),
            context: Some(200_000),
            cost: Some(CostTier::Low),
            languages: Some(vec![String::from("rust")]),
            vision: Some(false),
            max_size: Some(4),
            price: None,
            efforts: None,
        },
    );
    let mut roles = BTreeMap::new();
    roles.insert(
        String::from("implementation"),
        vec![String::from("primary"), String::from("fallback")],
    );
    let routing = EffectiveRouting {
        approved: vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    };

    let catalog = Catalog::from_config(&routing)?;
    let decision = catalog.route(&criteria()?);
    assert_eq!(
        decision
            .chosen()
            .map(replen_base::replen_routing::Route::model),
        Some(FIRST_MODEL)
    );
    assert_eq!(
        decision
            .chain()
            .get(1)
            .map(replen_base::replen_routing::Route::model),
        Some(SECOND_MODEL)
    );

    // A weight of 6 rejects the fallback, whose ceiling is 4.
    let heavy = catalog.route(&Criteria::new("implementation", 6)?);
    assert_eq!(
        heavy
            .chosen()
            .map(replen_base::replen_routing::Route::model),
        Some(FIRST_MODEL)
    );
    assert_eq!(heavy.chain().len(), 1);
    assert_eq!(
        heavy
            .rejected()
            .first()
            .map(replen_base::replen_routing::Rejection::reason),
        Some(&Reason::TooLarge { size: 6, max: 4 })
    );
    Ok(())
}

#[test]
fn an_incomplete_configuration_entry_is_refused_by_name() -> Fallible {
    // Every key `Catalog::from_config` reads is refused when it is absent,
    // naming the model and the key rather than defaulting the field. A default
    // would reject every request with a reason nobody could trace to a missing
    // key, which is the defect the refusal exists to prevent.
    let complete = || ModelRoute {
        provider: Some(String::from(FIRST)),
        model: Some(String::from(FIRST_MODEL)),
        context: Some(200_000),
        cost: Some(CostTier::Low),
        languages: Some(Vec::new()),
        vision: Some(false),
        max_size: Some(6),
        price: None,
        efforts: None,
    };
    for key in ["context", "cost", "languages", "vision", "max_size"] {
        let mut route = complete();
        match key {
            "context" => route.context = None,
            "cost" => route.cost = None,
            "languages" => route.languages = None,
            "vision" => route.vision = None,
            "max_size" => route.max_size = None,
            _ => unreachable!(),
        }
        let mut models = BTreeMap::new();
        models.insert(String::from("broken"), route);
        let routing = EffectiveRouting {
            approved: vec![String::from(FIRST)],
            roles: BTreeMap::new(),
            models,
        };
        let error = Catalog::from_config(&routing)
            .err()
            .ok_or_else(|| format!("an entry with no `{key}` was accepted"))?;
        assert_eq!(error.code(), "routing.incomplete_entry", "{key}");
        let text = error.to_string();
        assert!(text.contains("broken"), "{key}: {text}");
        assert!(text.contains(key), "{key}: {text}");
    }
    Ok(())
}

#[test]
fn an_unconfigured_role_explains_itself_instead_of_only_failing() -> Fallible {
    let catalog = catalog()?;
    let decision = catalog.route(&Criteria::new("review", 1)?);
    let text = decision.explain();
    assert!(text.contains("role     review"), "{text}");
    assert!(text.contains("chosen   none"), "{text}");
    assert!(
        text.contains("no candidate list is configured for this role"),
        "{text}"
    );
    Ok(())
}
