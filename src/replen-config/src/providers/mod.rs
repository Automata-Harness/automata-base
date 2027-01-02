//! `OpenCode`- and PI-shaped provider configuration templates.
//!
//! The workspace TOML catalog predates these templates. This module parses the
//! two external document shapes into the same [`ProviderEntry`]/[`ModelRoute`]
//! values so the rest of the tree has one catalog, while refusing unknown
//! fields and adapter packages by name.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::replen_config::schema::{ModelRoute, ProviderEntry, ProviderKind};

pub mod opencode;
pub mod pi;
pub mod presets;

/// One template parsing refusal naming the field that was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// The refused field, or empty when the refusal names no field.
    pub field: String,
    /// The refusal reason shown to the operator.
    pub message: String,
}

impl TemplateError {
    /// A refusal that names no single field.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            field: String::new(),
            message: message.into(),
        }
    }

    /// A refusal naming the field that was refused.
    #[must_use]
    pub fn field(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.field.is_empty() {
            write!(formatter, "{}", self.message)
        } else {
            write!(formatter, "{}: {}", self.field, self.message)
        }
    }
}

impl std::error::Error for TemplateError {}

/// One parsed model from an external template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateModel {
    /// The model id the template declares.
    pub id: String,
    /// The display name, when the template provides one.
    pub name: Option<String>,
    /// The context window in tokens, when declared.
    pub context: Option<u32>,
    /// The maximum output tokens, when declared.
    pub output: Option<u32>,
    /// The reasoning effort labels the model accepts.
    pub efforts: Option<Vec<String>>,
    /// Whether the model accepts image input.
    pub vision: Option<bool>,
    /// Whether the model supports tool calls.
    pub tools: Option<bool>,
    /// Whether the model exposes a reasoning effort.
    pub reasoning: Option<bool>,
}

/// One parsed provider from an external template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateProvider {
    /// The display name, when the template provides one.
    pub name: Option<String>,
    /// The wire protocol the provider speaks.
    pub kind: ProviderKind,
    /// The endpoint base URL, when declared.
    pub base_url: Option<String>,
    /// The provider's default model id, when declared.
    pub default_model: Option<String>,
    /// Environment variables the template requires.
    pub env: Vec<String>,
    /// Extra request headers sent to the provider.
    pub headers: BTreeMap<String, String>,
    /// A JSON body fragment merged into every request.
    pub body: Option<Value>,
    /// The provider's models keyed by template key.
    pub models: BTreeMap<String, TemplateModel>,
}

/// A complete parsed provider template document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderTemplate {
    /// The providers keyed by their catalog name.
    pub providers: BTreeMap<String, TemplateProvider>,
    /// Top-level default model reference (`provider/model`).
    pub default_model: Option<String>,
}

impl ProviderTemplate {
    /// Provider catalog entries in the internal schema.
    #[must_use]
    pub fn catalog(&self) -> BTreeMap<String, ProviderEntry> {
        self.providers
            .iter()
            .map(|(name, provider)| {
                (
                    name.clone(),
                    ProviderEntry {
                        kind: Some(provider.kind),
                        base_url: provider.base_url.clone(),
                        default_model: provider.default_model.clone(),
                        credential: None,
                        env: None,
                        gateway: None,
                        auth_header: None,
                        auth_scheme: None,
                    },
                )
            })
            .collect()
    }

    /// Model routes in the internal schema, keyed by model id.
    #[must_use]
    pub fn routes(&self) -> BTreeMap<String, ModelRoute> {
        let mut routes = BTreeMap::new();
        for (provider_name, provider) in &self.providers {
            for (model_key, model) in &provider.models {
                let efforts = model.efforts.clone();
                let key = if routes.contains_key(model_key) {
                    format!("{provider_name}/{model_key}")
                } else {
                    model_key.clone()
                };
                routes.insert(
                    key,
                    ModelRoute {
                        provider: Some(provider_name.clone()),
                        model: Some(model.id.clone()),
                        context: model.context,
                        cost: None,
                        languages: None,
                        vision: model.vision,
                        max_size: None,
                        price: None,
                        efforts,
                    },
                );
            }
        }
        routes
    }

    /// Convert into a configuration table fragment that merges like a TOML
    /// layer (`providers.catalog` and `routing.models`).
    #[must_use]
    pub fn to_config_table(&self) -> toml::value::Table {
        let catalog = self.catalog();
        let routes = self.routes();
        let mut table = toml::value::Table::new();
        let mut providers = toml::value::Table::new();
        let mut catalog_table = toml::value::Table::new();
        for (name, entry) in catalog {
            let mut item = toml::value::Table::new();
            if let Some(kind) = entry.kind {
                item.insert(
                    String::from("kind"),
                    toml::Value::String(
                        match kind {
                            ProviderKind::Openai => "openai",
                            ProviderKind::Anthropic => "anthropic",
                            ProviderKind::Gemini => "gemini",
                            ProviderKind::Local => "local",
                            ProviderKind::Mock => "mock",
                        }
                        .to_owned(),
                    ),
                );
            }
            if let Some(url) = entry.base_url {
                item.insert(String::from("base_url"), toml::Value::String(url));
            }
            if let Some(model) = entry.default_model {
                item.insert(String::from("default_model"), toml::Value::String(model));
            }
            catalog_table.insert(name, toml::Value::Table(item));
        }
        providers.insert(String::from("catalog"), toml::Value::Table(catalog_table));
        table.insert(String::from("providers"), toml::Value::Table(providers));

        let mut routing = toml::value::Table::new();
        let mut models = toml::value::Table::new();
        for (name, route) in routes {
            let mut item = toml::value::Table::new();
            if let Some(provider) = route.provider {
                item.insert(String::from("provider"), toml::Value::String(provider));
            }
            if let Some(model) = route.model {
                item.insert(String::from("model"), toml::Value::String(model));
            }
            if let Some(context) = route.context {
                item.insert(
                    String::from("context"),
                    toml::Value::Integer(i64::from(context)),
                );
            }
            if let Some(vision) = route.vision {
                item.insert(String::from("vision"), toml::Value::Boolean(vision));
            }
            if let Some(efforts) = route.efforts {
                item.insert(
                    String::from("efforts"),
                    toml::Value::Array(efforts.into_iter().map(toml::Value::String).collect()),
                );
            }
            models.insert(name, toml::Value::Table(item));
        }
        routing.insert(String::from("models"), toml::Value::Table(models));
        table.insert(String::from("routing"), toml::Value::Table(routing));
        table
    }

    /// Parse a generic JSON template choosing the `OpenCode` shape when it has a
    /// `providers`/`provider` member and the PI shape when it has `providers`
    /// with array `models`.
    ///
    /// # Errors
    /// Returns the parser's field refusal.
    pub fn parse_auto(source: &str) -> Result<Self, TemplateError> {
        opencode::parse(source).or_else(|opencode_error| {
            pi::parse(source).map_err(|pi_error| {
                TemplateError::new(format!(
                    "neither OpenCode nor PI provider document: opencode: {opencode_error}; pi: {pi_error}"
                ))
            })
        })
    }

    /// Convert an adapter package/api spelling into an internal kind.
    ///
    /// # Errors
    /// Names the refused package when no adapter exists.
    pub fn kind_from_package(field: &str, package: &str) -> Result<ProviderKind, TemplateError> {
        let normal = package.trim().to_ascii_lowercase();
        let normal = normal.strip_prefix("aisdk:").unwrap_or(&normal);
        let kind = match normal {
            "@opencode/ai/providers/openai-compatible"
            | "@ai-sdk/openai-compatible"
            | "openai-compatible"
            | "@opencode/ai/providers/openai"
            | "@ai-sdk/openai"
            | "openai"
            | "openai-responses"
            | "openai-completions" => ProviderKind::Openai,
            "@opencode/ai/providers/anthropic"
            | "@ai-sdk/anthropic"
            | "anthropic"
            | "anthropic-messages" => ProviderKind::Anthropic,
            "gemini" | "google" | "google-gemini" => ProviderKind::Gemini,
            "replen:mock" | "mock" => ProviderKind::Mock,
            "replen:local" | "local" | "ollama" => ProviderKind::Local,
            other => {
                return Err(TemplateError::field(
                    field,
                    format!("unknown provider adapter package `{other}`"),
                ));
            }
        };
        Ok(kind)
    }

    /// Parse one model id / optional settings into a route independently of
    /// a document, used by presets and tests.
    #[must_use]
    pub fn route_json(provider: &str, model: &TemplateModel) -> Value {
        json!({
            "provider": provider,
            "model": model.id,
            "context": model.context,
            "efforts": model.efforts,
            "vision": model.vision,
        })
    }
}

/// Parse an integer bound into `u32`, refusing negatives and overflow.
pub(crate) fn u32_field(field: &str, value: &Value) -> Result<u32, TemplateError> {
    let number = value
        .as_u64()
        .ok_or_else(|| TemplateError::field(field, "expected a non-negative integer"))?;
    u32::try_from(number).map_err(|_| TemplateError::field(field, "integer is larger than u32"))
}

/// Refuse an unknown object member by name.
pub(crate) fn refuse_unknown(
    field: &str,
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), TemplateError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(TemplateError::field(
                format!("{field}.{key}"),
                format!("unknown field `{key}`"),
            ));
        }
    }
    Ok(())
}
