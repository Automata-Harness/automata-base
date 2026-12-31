//! Provider template parity and refusal tests (`OpenCode`, PI, TOML).

use std::collections::BTreeMap;
use std::path::PathBuf;

use automata_config::providers::{self, ProviderTemplate};
use automata_config::schema::{ModelRoute, ProviderEntry};
use automata_config::{Layers, ProviderKind, resolve};
use serde_json::Value;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::path::PathBuf::from("/tmp/opencode").join(format!(
        "automata-provider-template-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos())
    ));
    std::fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    dir
}

fn toml_fixture() -> (
    BTreeMap<String, ProviderEntry>,
    BTreeMap<String, ModelRoute>,
) {
    let dir = temp_dir("toml");
    std::fs::write(dir.join("providers.toml"), providers::presets::TOML_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write toml"));
    let resolved = resolve(&Layers::new().with_workspace(&dir))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve toml fixture"));
    let mut catalog = resolved.config().providers.catalog.clone();
    catalog.remove("mock");
    let routes = resolved.config().routing.models.clone();
    let _ = std::fs::remove_dir_all(&dir);
    (catalog, routes)
}

fn assert_matches_toml(template: &ProviderTemplate) {
    let (catalog, routes) = toml_fixture();
    assert_eq!(
        template.catalog(),
        catalog,
        "provider catalog differs from TOML"
    );
    let mut template_routes = template.routes();
    let mut toml_routes = routes;
    template_routes.retain(|key, _| key != "mock" && !catalog.contains_key(key));
    toml_routes.retain(|key, _| {
        template_routes.contains_key(key) || key.starts_with("deepseek") || key.starts_with("glm")
    });
    // Compare only the model entries the template declares.
    for (key, route) in &template_routes {
        let expected = toml_routes
            .get(key)
            .unwrap_or_else(|| panic!("TOML fixture is missing route {key}"));
        assert_eq!(route.provider, expected.provider, "provider for {key}");
        assert_eq!(route.model, expected.model, "model for {key}");
        assert_eq!(route.context, expected.context, "context for {key}");
        assert_eq!(route.vision, expected.vision, "vision for {key}");
        assert_eq!(route.efforts, expected.efforts, "efforts for {key}");
    }
    assert_eq!(template_routes.len(), 2, "both preset models are declared");
    assert!(template_routes.contains_key("deepseek-v4.1-flash-fast"));
    assert!(template_routes.contains_key("glm-5.3-abliterated"));
    let refuseless = template
        .providers
        .get("refuseless")
        .unwrap_or_else(|| panic!("{}", "refuseless provider"));
    assert_eq!(refuseless.kind, ProviderKind::Openai);
    assert_eq!(
        refuseless.base_url.as_deref(),
        Some("https://api.refuseless.com/v1")
    );
    assert_eq!(
        refuseless.default_model.as_deref(),
        Some("deepseek-v4.1-flash-fast")
    );
    assert_eq!(
        refuseless.env,
        vec![String::from("AUTOMATA_REFUSELESS_KEY")]
    );
    assert!(!template.providers.contains_key("synthetic"));
}

#[test]
fn opencode_pi_and_toml_fixtures_map_to_the_same_catalog() {
    let opencode = providers::opencode::parse(providers::presets::OPENCODE_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "opencode fixture parses"));
    assert_matches_toml(&opencode);
    let pi = providers::pi::parse(providers::presets::PI_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "PI fixture parses"));
    assert_matches_toml(&pi);
    assert_eq!(
        opencode.catalog(),
        pi.catalog(),
        "OpenCode and PI catalogs match"
    );
    let opencode_routes = opencode.routes();
    let pi_routes = pi.routes();
    for key in ["deepseek-v4.1-flash-fast", "glm-5.3-abliterated"] {
        let left = &opencode_routes[key];
        let right = &pi_routes[key];
        assert_eq!(left.provider, right.provider);
        assert_eq!(left.model, right.model);
        assert_eq!(left.context, right.context);
        assert_eq!(left.vision, right.vision);
        assert_eq!(left.efforts, right.efforts);
    }
    assert!(providers::presets::opencode().is_ok());
    assert!(providers::presets::pi().is_ok());
}

#[test]
fn removing_a_model_from_one_fixture_breaks_parity() {
    let mut value: Value = serde_json::from_str(providers::presets::OPENCODE_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "valid json"));
    value["providers"]["refuseless"]["models"]
        .as_object_mut()
        .unwrap_or_else(|| panic!("{}", "models"))
        .remove("glm-5.3-abliterated");
    let mutated = providers::opencode::parse(&value.to_string())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "mutated parses"));
    let baseline = providers::opencode::parse(providers::presets::OPENCODE_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "baseline"));
    assert_ne!(mutated.routes(), baseline.routes());
    assert!(!mutated.routes().contains_key("glm-5.3-abliterated"));
    let pi = providers::pi::parse(providers::presets::PI_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "PI fixture"));
    assert!(pi.routes().contains_key("glm-5.3-abliterated"));
    assert_ne!(mutated.routes(), pi.routes());
}

#[test]
fn opencode_v1_import_and_refusals_name_the_field() {
    let v1 = r#"{
        "provider": {
            "refuseless": {
                "name": "Refuseless",
                "npm": "@ai-sdk/openai-compatible",
                "api": "https://api.refuseless.com/v1",
                "models": {
                    "glm-5.3-abliterated": { "name": "GLM" }
                }
            }
        }
    }"#;
    let parsed = providers::opencode::parse(v1)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "v1 shape imports"));
    let provider = parsed
        .providers
        .get("refuseless")
        .unwrap_or_else(|| panic!("{}", "provider"));
    assert_eq!(provider.kind, ProviderKind::Openai);
    assert_eq!(
        provider.base_url.as_deref(),
        Some("https://api.refuseless.com/v1")
    );
    assert_eq!(
        provider.default_model.as_deref(),
        Some("glm-5.3-abliterated")
    );

    let unknown_kind = r#"{"providers":{"x":{"package":"@acme/unknown","settings":{"baseURL":"https://x.test"},"models":{}}}}"#;
    let error = providers::opencode::parse(unknown_kind)
        .err()
        .unwrap_or_else(|| panic!("{}", "unknown package refused"));
    assert!(
        error
            .to_string()
            .contains("unknown provider adapter package"),
        "{error}"
    );
    assert!(error.field.contains("package"), "{error:?}");

    let unknown_field =
        r#"{"providers":{"x":{"package":"automata:mock","bogus":true,"models":{}}}}"#;
    let error = providers::opencode::parse(unknown_field)
        .err()
        .unwrap_or_else(|| panic!("{}", "unknown key refused"));
    assert!(error.to_string().contains("bogus"), "{error}");

    let inline_key = r#"{"provider":{"x":{"npm":"@ai-sdk/openai","options":{"baseURL":"https://x.test","apiKey":"example-inline-key"},"models":{}}}}"#;
    let error = providers::opencode::parse(inline_key)
        .err()
        .unwrap_or_else(|| panic!("{}", "inline key refused"));
    assert!(error.field.contains("apiKey"), "{error:?}");

    let bad_pi =
        r#"{"providers":{"x":{"api":"@acme/nope","baseUrl":"https://x.test","models":[]}}}"#;
    let error = providers::pi::parse(bad_pi)
        .err()
        .unwrap_or_else(|| panic!("{}", "unknown PI api refused"));
    assert!(
        error
            .to_string()
            .contains("unknown provider adapter package"),
        "{error}"
    );
}

#[test]
fn resolver_loads_opencode_and_pi_documents_from_layer_directories() {
    let dir = temp_dir("resolve-json");
    std::fs::write(
        dir.join("providers.json"),
        providers::presets::OPENCODE_PRESET,
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "write"));
    let resolved = resolve(&Layers::new().with_workspace(&dir))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "providers.json resolves"));
    assert_eq!(
        resolved.config().providers.catalog["refuseless"].kind,
        Some(ProviderKind::Openai)
    );
    assert_eq!(
        resolved.config().routing.models["deepseek-v4.1-flash-fast"]
            .efforts
            .as_deref(),
        Some(
            &[
                String::from("off"),
                String::from("low"),
                String::from("high"),
                String::from("max")
            ][..]
        )
    );
    assert!(!resolved.config().routing.models.contains_key("synthetic-1"));
    assert!(
        resolved
            .consulted()
            .iter()
            .any(|origin| origin.to_string().contains("providers.json")),
        "consulted origins name providers.json"
    );

    std::fs::remove_file(dir.join("providers.json"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "remove"));
    std::fs::write(dir.join("models.json"), providers::presets::PI_PRESET)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write pi"));
    let resolved = resolve(&Layers::new().with_workspace(&dir))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "models.json resolves"));
    assert_eq!(
        resolved.config().providers.catalog["refuseless"].kind,
        Some(ProviderKind::Openai)
    );
    assert!(
        resolved
            .config()
            .routing
            .models
            .contains_key("glm-5.3-abliterated")
    );
    assert!(
        resolved
            .consulted()
            .iter()
            .any(|origin| origin.to_string().contains("models.json")),
        "consulted origins name models.json"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
