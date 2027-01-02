//! `OpenCode`-shaped provider document parser.
//!
//! Accepts the v2 `providers.<id>` shape (`package`, `settings.baseURL`,
//! `models` map) and imports the v1 singular `provider.<id>` shape (`npm`,
//! `api`, `options`) into the same internal catalog.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{
    ProviderTemplate, TemplateError, TemplateModel, TemplateProvider, refuse_unknown, u32_field,
};

/// Parse one `OpenCode` JSON/JSONC-ish document (comments are not accepted).
///
/// # Errors
/// Returns a field refusal naming unknown keys, adapters or malformed values.
pub fn parse(source: &str) -> Result<ProviderTemplate, TemplateError> {
    let value: Value = serde_json::from_str(source)
        .map_err(|error| TemplateError::new(format!("invalid JSON: {error}")))?;
    let root = value
        .as_object()
        .ok_or_else(|| TemplateError::new("provider document must be a JSON object"))?;
    refuse_unknown(
        "provider document",
        root,
        &[
            "$schema",
            "model",
            "providers",
            "provider",
            "routing",
            "username",
        ],
    )?;
    let default_model = root.get("model").and_then(Value::as_str).map(str::to_owned);
    let (providers_value, field) = if let Some(providers) = root.get("providers") {
        (providers, "providers")
    } else if let Some(providers) = root.get("provider") {
        (providers, "provider")
    } else {
        return Err(TemplateError::field(
            "providers",
            "missing `providers` object",
        ));
    };
    let map = providers_value
        .as_object()
        .ok_or_else(|| TemplateError::field(field, "expected an object keyed by provider id"))?;
    let mut providers = BTreeMap::new();
    for (provider_id, raw) in map {
        let parsed = parse_provider(provider_id, raw, field)?;
        providers.insert(provider_id.to_owned(), parsed);
    }
    if let Some(default) = &default_model
        && let Some((provider_id, model_id)) = default.split_once('/')
        && let Some(provider) = providers.get_mut(provider_id)
    {
        if !provider.models.is_empty() && !provider.models.contains_key(model_id) {
            return Err(TemplateError::field(
                "model",
                format!("default model `{default}` is not declared by provider `{provider_id}`"),
            ));
        }
        provider.default_model = Some(model_id.to_owned());
    }
    Ok(ProviderTemplate {
        providers,
        default_model,
    })
}

fn parse_provider(
    provider_id: &str,
    value: &Value,
    root_field: &str,
) -> Result<TemplateProvider, TemplateError> {
    let field = format!("{root_field}.{provider_id}");
    let object = value
        .as_object()
        .ok_or_else(|| TemplateError::field(&field, "expected an object"))?;
    let format = if object.contains_key("package")
        || object.contains_key("settings")
        || !object.contains_key("npm") && !object.contains_key("options")
    {
        ProviderFormat::V2
    } else {
        ProviderFormat::V1
    };
    refuse_provider_keys(&field, object, format)?;
    let (kind, base_url) = provider_endpoint(&field, object)?;
    let env = object
        .get("env")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .map_or_default(effort_labels);
    let headers = provider_headers(&field, object)?;
    let body = object.get("body").cloned();
    let models = provider_models(&field, object)?;
    let default_model = models.keys().next().cloned();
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

#[derive(Clone, Copy)]
enum ProviderFormat {
    V1,
    V2,
}

/// Refuse keys outside the shape the document declares (v2 or v1).
fn refuse_provider_keys(
    field: &str,
    object: &serde_json::Map<String, Value>,
    format: ProviderFormat,
) -> Result<(), TemplateError> {
    if matches!(format, ProviderFormat::V2) {
        refuse_unknown(
            field,
            object,
            &[
                "name",
                "env",
                "package",
                "settings",
                "headers",
                "body",
                "models",
                "canonical",
                "compatibility",
            ],
        )
    } else {
        refuse_unknown(
            field,
            object,
            &["name", "env", "npm", "api", "options", "models"],
        )
    }
}

/// The provider protocol and base URL, refusing adapters and inline keys.
fn provider_endpoint(
    field: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<(crate::replen_config::schema::ProviderKind, Option<String>), TemplateError> {
    let package = if let Some(package) = object.get("package").and_then(Value::as_str) {
        package.to_owned()
    } else if let Some(npm) = object.get("npm").and_then(Value::as_str) {
        npm.to_owned()
    } else {
        return Err(TemplateError::field(
            format!("{field}.package"),
            "missing provider `package` (or v1 `npm`)",
        ));
    };
    let kind = ProviderTemplate::kind_from_package(&format!("{field}.package"), &package)?;
    let mut base_url = None;
    if let Some(settings) = object.get("settings") {
        let settings_object = settings.as_object().ok_or_else(|| {
            TemplateError::field(format!("{field}.settings"), "expected an object")
        })?;
        refuse_unknown(
            &format!("{field}.settings"),
            settings_object,
            &["baseURL", "timeout", "headerTimeout", "chunkTimeout"],
        )?;
        if let Some(url) = settings_object.get("baseURL").and_then(Value::as_str) {
            base_url = Some(url.to_owned());
        }
    }
    if let Some(url) = object.get("api").and_then(Value::as_str) {
        base_url = Some(url.to_owned());
    }
    if let Some(options) = object.get("options") {
        let options_object = options.as_object().ok_or_else(|| {
            TemplateError::field(format!("{field}.options"), "expected an object")
        })?;
        refuse_unknown(
            &format!("{field}.options"),
            options_object,
            &["baseURL", "apiKey", "timeout"],
        )?;
        if let Some(url) = options_object.get("baseURL").and_then(Value::as_str) {
            base_url = Some(url.to_owned());
        }
        if options_object.contains_key("apiKey") {
            return Err(TemplateError::field(
                format!("{field}.options.apiKey"),
                "inline API keys are refused; declare `env` or use the replen auth store",
            ));
        }
    }
    if base_url.is_none() && !matches!(kind, crate::replen_config::schema::ProviderKind::Mock) {
        return Err(TemplateError::field(
            format!("{field}.settings.baseURL"),
            "live provider template requires `settings.baseURL`",
        ));
    }
    Ok((kind, base_url))
}

/// The provider's extra request headers, refusing non-string values.
fn provider_headers(
    field: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, String>, TemplateError> {
    let Some(value) = object.get("headers") else {
        return Ok(BTreeMap::new());
    };
    let headers_object = value.as_object().ok_or_else(|| {
        TemplateError::field(format!("{field}.headers"), "expected an object of strings")
    })?;
    let mut out = BTreeMap::new();
    for (key, value) in headers_object {
        let text = value.as_str().ok_or_else(|| {
            TemplateError::field(
                format!("{field}.headers.{key}"),
                "header value must be a string",
            )
        })?;
        out.insert(key.clone(), text.to_owned());
    }
    Ok(out)
}

/// The provider's models keyed by the template's model id.
fn provider_models(
    field: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, TemplateModel>, TemplateError> {
    let mut models = BTreeMap::new();
    let Some(models_value) = object.get("models") else {
        return Ok(models);
    };
    let models_object = models_value.as_object().ok_or_else(|| {
        TemplateError::field(
            format!("{field}.models"),
            "expected an object keyed by model id",
        )
    })?;
    for (model_id, raw_model) in models_object {
        let parsed = parse_model(&format!("{field}.models.{model_id}"), model_id, raw_model)?;
        models.insert(model_id.to_owned(), parsed);
    }
    Ok(models)
}

/// The model facts gathered from one template entry.
#[derive(Default)]
struct ModelFacts {
    context: Option<u32>,
    output: Option<u32>,
    vision: Option<bool>,
    tools: Option<bool>,
    efforts: Option<Vec<String>>,
    reasoning: Option<bool>,
}

fn parse_model(field: &str, model_id: &str, value: &Value) -> Result<TemplateModel, TemplateError> {
    let object = value
        .as_object()
        .ok_or_else(|| TemplateError::field(field, "expected an object"))?;
    refuse_unknown(
        field,
        object,
        &[
            "name",
            "modelID",
            "limit",
            "capabilities",
            "reasoning",
            "variants",
            "settings",
            "body",
            "headers",
            "cost",
            "release_date",
        ],
    )?;
    let mut facts = ModelFacts::default();
    parse_limits(field, object, &mut facts)?;
    if parse_capabilities(field, object, &mut facts)? {
        return finish_model(field, model_id, object, facts);
    }
    parse_reasoning(field, object, &mut facts)?;
    finish_model(field, model_id, object, facts)
}

/// Read `limit.context` and `limit.output` into the model facts.
fn parse_limits(
    field: &str,
    object: &serde_json::Map<String, Value>,
    facts: &mut ModelFacts,
) -> Result<(), TemplateError> {
    let Some(limit) = object.get("limit") else {
        return Ok(());
    };
    let limit_object = limit
        .as_object()
        .ok_or_else(|| TemplateError::field(format!("{field}.limit"), "expected an object"))?;
    refuse_unknown(
        &format!("{field}.limit"),
        limit_object,
        &["context", "input", "output"],
    )?;
    if let Some(value) = limit_object.get("context") {
        facts.context = Some(u32_field(&format!("{field}.limit.context"), value)?);
    }
    if let Some(value) = limit_object.get("output") {
        facts.output = Some(u32_field(&format!("{field}.limit.output"), value)?);
    }
    Ok(())
}

/// Read `capabilities` into the model facts.
///
/// Returns `true` when `capabilities.reasoning` was present and fully
/// describes the reasoning flag, which takes precedence over the top-level
/// `reasoning` key.
fn parse_capabilities(
    field: &str,
    object: &serde_json::Map<String, Value>,
    facts: &mut ModelFacts,
) -> Result<bool, TemplateError> {
    let Some(capabilities) = object.get("capabilities") else {
        return Ok(false);
    };
    let capabilities_object = capabilities.as_object().ok_or_else(|| {
        TemplateError::field(format!("{field}.capabilities"), "expected an object")
    })?;
    refuse_unknown(
        &format!("{field}.capabilities"),
        capabilities_object,
        &["tools", "reasoning", "vision", "streaming", "temperature"],
    )?;
    facts.vision = capabilities_object.get("vision").and_then(Value::as_bool);
    facts.tools = capabilities_object.get("tools").and_then(Value::as_bool);
    let Some(reasoning) = capabilities_object.get("reasoning") else {
        return Ok(false);
    };
    if let Some(flag) = reasoning.as_bool() {
        facts.reasoning = Some(flag);
        return Ok(true);
    }
    let Some(reasoning_object) = reasoning.as_object() else {
        return Ok(false);
    };
    refuse_unknown(
        &format!("{field}.capabilities.reasoning"),
        reasoning_object,
        &["supported", "effort", "toggle", "budget"],
    )?;
    facts.reasoning = Some(
        reasoning_object
            .get("supported")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    );
    facts.efforts = reasoning_object
        .get("effort")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .map(effort_labels);
    Ok(true)
}

/// Read the top-level `reasoning` flag or its object form.
fn parse_reasoning(
    field: &str,
    object: &serde_json::Map<String, Value>,
    facts: &mut ModelFacts,
) -> Result<(), TemplateError> {
    facts.reasoning = object.get("reasoning").and_then(Value::as_bool);
    let Some(reasoning_value) = object.get("reasoning") else {
        return Ok(());
    };
    let Some(reasoning_object) = reasoning_value.as_object() else {
        return Ok(());
    };
    refuse_unknown(
        &format!("{field}.reasoning"),
        reasoning_object,
        &["supported", "effort", "toggle"],
    )?;
    facts.reasoning = reasoning_object.get("supported").and_then(Value::as_bool);
    facts.efforts = reasoning_object
        .get("effort")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .map(effort_labels);
    Ok(())
}

/// The string labels in a JSON array, ignoring non-strings.
fn effort_labels(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn finish_model(
    field: &str,
    model_id: &str,
    object: &serde_json::Map<String, Value>,
    facts: ModelFacts,
) -> Result<TemplateModel, TemplateError> {
    let id = object
        .get("modelID")
        .and_then(Value::as_str)
        .unwrap_or(model_id)
        .to_owned();
    if let Some(variants) = object.get("variants")
        && !variants.is_array()
    {
        return Err(TemplateError::field(
            format!("{field}.variants"),
            "expected an array",
        ));
    }
    Ok(TemplateModel {
        id,
        name: object
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        context: facts.context,
        output: facts.output,
        efforts: facts.efforts,
        vision: facts.vision,
        tools: facts.tools,
        reasoning: facts.reasoning,
    })
}
