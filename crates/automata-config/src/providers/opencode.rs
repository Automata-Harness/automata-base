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

#[expect(
    clippy::too_many_lines,
    reason = "the parser reads one provider schema in field order"
)]
fn parse_provider(
    provider_id: &str,
    value: &Value,
    root_field: &str,
) -> Result<TemplateProvider, TemplateError> {
    let field = format!("{root_field}.{provider_id}");
    let object = value
        .as_object()
        .ok_or_else(|| TemplateError::field(&field, "expected an object"))?;
    let v2 = object.contains_key("package")
        || object.contains_key("settings")
        || !object.contains_key("npm") && !object.contains_key("options");
    if v2 {
        refuse_unknown(
            &field,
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
        )?;
    } else {
        refuse_unknown(
            &field,
            object,
            &["name", "env", "npm", "api", "options", "models"],
        )?;
    }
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
    let env = object
        .get("env")
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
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
                "inline API keys are refused; declare `env` or use the automata auth store",
            ));
        }
    }
    if base_url.is_none() && !matches!(kind, crate::schema::ProviderKind::Mock) {
        return Err(TemplateError::field(
            format!("{field}.settings.baseURL"),
            "live provider template requires `settings.baseURL`",
        ));
    }
    let headers = object
        .get("headers")
        .map(|value| {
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
            Ok::<_, TemplateError>(out)
        })
        .transpose()?
        .unwrap_or_default();
    let body = object.get("body").cloned();
    let mut models = BTreeMap::new();
    if let Some(models_value) = object.get("models") {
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
    }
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

#[expect(
    clippy::too_many_lines,
    reason = "the parser reads one model schema in field order"
)]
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
    let mut context = None;
    let mut output = None;
    if let Some(limit) = object.get("limit") {
        let limit_object = limit
            .as_object()
            .ok_or_else(|| TemplateError::field(format!("{field}.limit"), "expected an object"))?;
        refuse_unknown(
            &format!("{field}.limit"),
            limit_object,
            &["context", "input", "output"],
        )?;
        if let Some(value) = limit_object.get("context") {
            context = Some(u32_field(&format!("{field}.limit.context"), value)?);
        }
        if let Some(value) = limit_object.get("output") {
            output = Some(u32_field(&format!("{field}.limit.output"), value)?);
        }
    }
    let mut vision = None;
    let mut tools = None;
    if let Some(capabilities) = object.get("capabilities") {
        let capabilities_object = capabilities.as_object().ok_or_else(|| {
            TemplateError::field(format!("{field}.capabilities"), "expected an object")
        })?;
        refuse_unknown(
            &format!("{field}.capabilities"),
            capabilities_object,
            &["tools", "reasoning", "vision", "streaming", "temperature"],
        )?;
        vision = capabilities_object.get("vision").and_then(Value::as_bool);
        tools = capabilities_object.get("tools").and_then(Value::as_bool);
        if let Some(reasoning) = capabilities_object.get("reasoning") {
            if let Some(flag) = reasoning.as_bool() {
                return finish_model(
                    field,
                    model_id,
                    object,
                    context,
                    output,
                    vision,
                    tools,
                    None,
                    Some(flag),
                );
            }
            if let Some(reasoning_object) = reasoning.as_object() {
                refuse_unknown(
                    &format!("{field}.capabilities.reasoning"),
                    reasoning_object,
                    &["supported", "effort", "toggle", "budget"],
                )?;
                let supported = reasoning_object
                    .get("supported")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let efforts = reasoning_object
                    .get("effort")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    });
                return finish_model(
                    field,
                    model_id,
                    object,
                    context,
                    output,
                    vision,
                    tools,
                    efforts,
                    Some(supported),
                );
            }
        }
    }
    let mut efforts = None;
    let mut reasoning = object.get("reasoning").and_then(Value::as_bool);
    if let Some(reasoning_value) = object.get("reasoning")
        && let Some(reasoning_object) = reasoning_value.as_object()
    {
        refuse_unknown(
            &format!("{field}.reasoning"),
            reasoning_object,
            &["supported", "effort", "toggle"],
        )?;
        reasoning = reasoning_object.get("supported").and_then(Value::as_bool);
        efforts = reasoning_object
            .get("effort")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
    }
    finish_model(
        field, model_id, object, context, output, vision, tools, efforts, reasoning,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_model(
    field: &str,
    model_id: &str,
    object: &serde_json::Map<String, Value>,
    context: Option<u32>,
    output: Option<u32>,
    vision: Option<bool>,
    tools: Option<bool>,
    efforts: Option<Vec<String>>,
    reasoning: Option<bool>,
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
        context,
        output,
        efforts,
        vision,
        tools,
        reasoning,
    })
}
