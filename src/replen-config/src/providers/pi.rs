//! PI-shaped `models.json` provider parser.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{
    ProviderTemplate, TemplateError, TemplateModel, TemplateProvider, refuse_unknown, u32_field,
};

/// Parse a PI `models.json` document.
///
/// # Errors
/// Returns a field refusal naming unknown fields or adapter kinds.
pub fn parse(source: &str) -> Result<ProviderTemplate, TemplateError> {
    let value: Value = serde_json::from_str(source)
        .map_err(|error| TemplateError::new(format!("invalid JSON: {error}")))?;
    let root = value
        .as_object()
        .ok_or_else(|| TemplateError::new("PI models.json must be an object"))?;
    if root.contains_key("providers") && root.get("providers").is_some_and(Value::is_object) {
        let Some(providers_object) = root.get("providers").and_then(Value::as_object) else {
            return Err(TemplateError::field(
                "providers",
                "PI models.json requires a `providers` object",
            ));
        };
        // Distinguish OpenCode v2 (models is an object) from PI (models is an array).
        let pi_shaped = providers_object.values().any(|provider| {
            provider
                .get("models")
                .is_some_and(|models| models.is_array() || models.is_null())
        }) || providers_object.values().any(|provider| {
            provider
                .as_object()
                .is_some_and(|object| object.contains_key("api") || object.contains_key("baseUrl"))
        });
        if !pi_shaped {
            return Err(TemplateError::field(
                "providers",
                "not a PI-shaped models.json document",
            ));
        }
        refuse_unknown("models.json", root, &["providers", "$schema"])?;
        let mut providers = BTreeMap::new();
        for (provider_id, raw) in providers_object {
            providers.insert(provider_id.to_owned(), parse_provider(provider_id, raw)?);
        }
        return Ok(ProviderTemplate {
            providers,
            default_model: None,
        });
    }
    Err(TemplateError::field(
        "providers",
        "PI models.json requires a `providers` object",
    ))
}

fn parse_provider(provider_id: &str, value: &Value) -> Result<TemplateProvider, TemplateError> {
    let field = format!("providers.{provider_id}");
    let object = value
        .as_object()
        .ok_or_else(|| TemplateError::field(&field, "expected an object"))?;
    refuse_unknown(
        &field,
        object,
        &[
            "baseUrl", "baseURL", "apiKey", "api", "env", "name", "models", "headers", "options",
        ],
    )?;
    let api = object
        .get("api")
        .and_then(Value::as_str)
        .ok_or_else(|| TemplateError::field(format!("{field}.api"), "missing `api` adapter"))?;
    let kind = ProviderTemplate::kind_from_package(&format!("{field}.api"), api)?;
    let base_url = object
        .get("baseUrl")
        .or_else(|| object.get("baseURL"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if base_url.is_none() && !matches!(kind, crate::replen_config::schema::ProviderKind::Mock) {
        return Err(TemplateError::field(
            format!("{field}.baseUrl"),
            "live PI provider requires `baseUrl`",
        ));
    }
    let env = pi_env(object);
    let models = parse_models(&field, object)?;
    let default_model = models.keys().next().cloned();
    let headers = pi_headers(object);
    let body = object.get("options").cloned();
    Ok(TemplateProvider {
        name: object
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kind,
        base_url,
        default_model,
        env,
        headers,
        body,
        models,
    })
}

/// The declared environment names, falling back to the single `apiKey` name.
fn pi_env(object: &serde_json::Map<String, Value>) -> Vec<String> {
    object.get("env").and_then(Value::as_array).map_or_else(
        || {
            object
                .get("apiKey")
                .and_then(Value::as_str)
                .map_or_else(Vec::new, |name| vec![name.to_owned()])
        },
        |env| {
            env.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        },
    )
}

/// The provider's extra headers, ignoring non-string values.
fn pi_headers(object: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
    object
        .get("headers")
        .and_then(Value::as_object)
        .map_or_default(|headers| {
            headers
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|text| (key.clone(), text.to_owned()))
                })
                .collect()
        })
}

/// Parse the `models` array, keyed by each model's id.
fn parse_models(
    field: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, TemplateModel>, TemplateError> {
    let mut models_map = BTreeMap::new();
    let models_value = object
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            TemplateError::field(format!("{field}.models"), "expected an array of models")
        })?;
    for (index, raw_model) in models_value.iter().enumerate() {
        let model_field = format!("{field}.models[{index}]");
        let model = parse_model(&model_field, raw_model)?;
        models_map.insert(model.id.clone(), model);
    }
    Ok(models_map)
}

/// Parse one entry of the PI `models` array.
fn parse_model(model_field: &str, raw_model: &Value) -> Result<TemplateModel, TemplateError> {
    let model_object = raw_model
        .as_object()
        .ok_or_else(|| TemplateError::field(model_field, "expected an object"))?;
    refuse_unknown(
        model_field,
        model_object,
        &[
            "id",
            "name",
            "reasoning",
            "input",
            "cost",
            "contextWindow",
            "maxTokens",
            "reasoningEfforts",
            "efforts",
            "tools",
        ],
    )?;
    let id = model_object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| TemplateError::field(format!("{model_field}.id"), "missing model id"))?
        .to_owned();
    let context = model_object
        .get("contextWindow")
        .map(|value| u32_field(&format!("{model_field}.contextWindow"), value))
        .transpose()?;
    let output = model_object
        .get("maxTokens")
        .map(|value| u32_field(&format!("{model_field}.maxTokens"), value))
        .transpose()?;
    let vision = model_object
        .get("input")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .any(|item| item != "text")
        });
    let efforts = model_object
        .get("reasoningEfforts")
        .or_else(|| model_object.get("efforts"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
    let reasoning = model_object.get("reasoning").and_then(Value::as_bool);
    let tools = model_object.get("tools").and_then(Value::as_bool);
    Ok(TemplateModel {
        id,
        name: model_object
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        context,
        output,
        efforts,
        vision,
        tools,
        reasoning,
    })
}
