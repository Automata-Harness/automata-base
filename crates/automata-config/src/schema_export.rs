//! Machine-readable JSON Schema export for the two canonical TOML files.
//!
//! Configuration stays TOML; JSON exists only for schema/editor validation and
//! machine-readable CLI output. The document is versioned with the canonical
//! schema version so an editor or `taplo` check can refuse drift.

use serde_json::{Map, Value, json};

use crate::bootstrap::CURRENT_SCHEMA_VERSION;

fn object(properties: &Value) -> Value {
    json!({ "type": "object", "additionalProperties": false, "properties": properties })
}

fn string_array() -> Value {
    json!({ "type": "array", "items": { "type": "string" } })
}

fn core_defs() -> Map<String, Value> {
    let mut defs = Map::new();
    defs.insert(
        "surface".into(),
        json!({ "type": "string", "enum": ["tui", "web", "gui"] }),
    );
    defs.insert(
        "workspace".into(),
        object(&json!({
            "name": { "type": "string" },
            "state_dir": { "type": "string" },
            "cache_dir": { "type": "string" },
            "projects": string_array()
        })),
    );
    defs.insert(
        "tools".into(),
        object(&json!({
            "default_timeout_ms": { "type": "integer", "minimum": 0 },
            "max_output_bytes": { "type": "integer", "minimum": 0 },
            "backends": { "type": "object", "additionalProperties": { "type": "string" } }
        })),
    );
    defs.insert(
        "coverage".into(),
        object(&json!({
            "enabled": { "type": "boolean" },
            "require_evidence": { "type": "boolean" },
            "minimum_percent": { "type": "integer", "minimum": 0, "maximum": 100 }
        })),
    );
    defs.insert(
        "permissions".into(),
        object(&json!({
            "mode": { "type": "string", "enum": ["allow", "ask", "deny"] },
            "allow": string_array(),
            "ask": string_array(),
            "deny": string_array()
        })),
    );
    defs.insert(
        "git".into(),
        object(&json!({
            "history": { "type": "string", "enum": ["merge", "rebase", "squash"] },
            "lane_prefix": { "type": "string" },
            "commit_subject_limit": { "type": "integer", "minimum": 1 },
            "commit_body_width": { "type": "integer", "minimum": 1 }
        })),
    );
    defs
}

fn provider_defs() -> Map<String, Value> {
    let mut defs = Map::new();
    defs.insert(
        "providers".into(),
        object(&json!({
            "timeout_ms": { "type": "integer", "minimum": 0 },
            "max_retries": { "type": "integer", "minimum": 0, "maximum": 255 },
            "network": { "type": "string", "enum": ["on", "off"] },
            "catalog": { "type": "object", "additionalProperties": { "$ref": "#/$defs/provider" } }
        })),
    );
    defs.insert(
        "provider".into(),
        object(&json!({
            "kind": { "type": "string", "enum": ["openai", "anthropic", "local", "mock"] },
            "base_url": { "type": "string" },
            "default_model": { "type": "string" },
            "credential": { "type": "string" }
        })),
    );
    defs.insert(
        "routing".into(),
        object(&json!({
            "approved": string_array(),
            "roles": { "type": "object", "additionalProperties": string_array() },
            "models": { "type": "object", "additionalProperties": { "$ref": "#/$defs/model" } }
        })),
    );
    defs.insert(
        "model".into(),
        json!({
            "type": "object",
            "additionalProperties": true,
            "properties": { "provider": { "type": "string" }, "model": { "type": "string" } }
        }),
    );
    for name in ["browser", "network"] {
        defs.insert(name.into(), object(&json!({ "allow": string_array() })));
    }
    defs
}

fn extension_defs() -> Map<String, Value> {
    let mut defs = Map::new();
    defs.insert(
        "extensions".into(),
        object(&json!({
            "tools": { "type": "object", "additionalProperties": { "$ref": "#/$defs/extension" } },
            "plugins": { "type": "object", "additionalProperties": { "$ref": "#/$defs/extension" } }
        })),
    );
    defs.insert(
        "mcp".into(),
        object(&json!({
            "servers": { "type": "object", "additionalProperties": { "$ref": "#/$defs/mcpServer" } }
        })),
    );
    defs.insert(
        "mcpServer".into(),
        object(&json!({
            "transport": { "type": "string", "enum": ["stdio", "http"] },
            "command": { "type": "string" },
            "args": string_array(),
            "url": { "type": "string" },
            "env": string_array(),
            "credential": { "type": "string" },
            "tools": string_array()
        })),
    );
    defs.insert(
        "managed".into(),
        object(&json!({
            "allowed_providers": string_array(),
            "allowed_models": string_array(),
            "allowed_tools": string_array(),
            "allowed_plugins": string_array(),
            "allowed_mcp_servers": string_array(),
            "blocked_interceptors": string_array(),
            "allow_bypass": { "type": "boolean" },
            "allow_auto_build": { "type": "boolean" },
            "require_sandbox": { "type": "boolean" },
            "require_audit": { "type": "boolean" },
            "allow_telemetry": { "type": "boolean" }
        })),
    );
    defs.insert(
        "extension".into(),
        object(&json!({
            "enabled": { "type": "boolean" },
            "targets": {
                "type": "array", "items": { "$ref": "#/$defs/surface" },
                "minItems": 1, "uniqueItems": true
            },
            "build": { "type": "string", "enum": ["auto", "always", "never"] }
        })),
    );
    defs
}

/// JSON Schema (draft 2020-12) for `config.toml`.
#[must_use]
pub fn config_schema_json() -> Value {
    let mut defs = core_defs();
    defs.extend(provider_defs());
    defs.extend(extension_defs());
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://automata.local/schema/config.v1.json",
        "title": "Automata configuration",
        "description": "Canonical settings file. Policy lives in permissions.toml; defaults live in the binary.",
        "type": "object",
        "additionalProperties": false,
        "x-automata-schema-version": CURRENT_SCHEMA_VERSION,
        "x-automata-file": "config.toml",
        "properties": {
            "version": { "type": "integer", "minimum": 0 },
            "schema_version": { "const": CURRENT_SCHEMA_VERSION },
            "workspace": { "$ref": "#/$defs/workspace" },
            "tools": { "$ref": "#/$defs/tools" },
            "coverage": { "$ref": "#/$defs/coverage" },
            "permissions": { "$ref": "#/$defs/permissions" },
            "git": { "$ref": "#/$defs/git" },
            "providers": { "$ref": "#/$defs/providers" },
            "routing": { "$ref": "#/$defs/routing" },
            "browser": { "$ref": "#/$defs/browser" },
            "network": { "$ref": "#/$defs/network" },
            "extensions": { "$ref": "#/$defs/extensions" },
            "mcp": { "$ref": "#/$defs/mcp" },
            "managed": { "$ref": "#/$defs/managed" }
        },
        "$defs": Value::Object(defs)
    })
}

/// JSON Schema (draft 2020-12) for the policy file `permissions.toml`.
#[must_use]
pub fn permissions_schema_json() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://automata.local/schema/permissions.v1.json",
        "title": "Automata permissions",
        "description": "Permission policy meets across layers; a narrower layer can only narrow. Manifests declare needs, never grants.",
        "type": "object",
        "additionalProperties": false,
        "x-automata-schema-version": CURRENT_SCHEMA_VERSION,
        "x-automata-file": "permissions.toml",
        "properties": {
            "schema_version": { "const": CURRENT_SCHEMA_VERSION },
            "permissions": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mode": { "type": "string", "enum": ["allow", "ask", "deny"] },
                    "allow": string_array(),
                    "ask": string_array(),
                    "deny": string_array()
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_exports_are_versioned_and_closed() {
        let config = config_schema_json();
        assert_eq!(config["x-automata-schema-version"], 1);
        assert_eq!(config["properties"]["schema_version"]["const"], 1);
        assert_eq!(config["additionalProperties"], false);
        for key in [
            "providers",
            "routing",
            "extensions",
            "permissions",
            "managed",
            "tools",
            "mcp",
        ] {
            assert!(config["properties"].get(key).is_some(), "missing {key}");
        }
        let permissions = permissions_schema_json();
        assert_eq!(permissions["x-automata-schema-version"], 1);
        assert_eq!(permissions["x-automata-file"], "permissions.toml");
        assert_eq!(
            permissions["properties"]["permissions"]["additionalProperties"],
            false
        );
        assert!(
            config["$defs"]["provider"]["properties"]
                .get("credential")
                .is_some(),
            "the provider schema must expose the credential reference field"
        );
        assert!(
            config["$defs"]["permissions"]["properties"]
                .get("ask")
                .is_some(),
            "the config permissions schema must expose ask rules"
        );
        assert!(
            config["$defs"]["managed"]["properties"]
                .get("allowed_providers")
                .is_some(),
            "the config managed schema must expose the allowlists and mode flags"
        );
    }
}
