// SPDX-License-Identifier: MIT OR Apache-2.0
//! Versioned plugin SDK schema export shared with the host CLI and docs.
//!
//! The closed catalogs are rendered to one JSON document so plugin authors can
//! regenerate SDK constants and conformance fixtures without hand-copying lists.

use serde_json::{Value, json};

/// Render the versioned plugin/SDK schema matrix and closed catalogs.
///
/// # Errors
///
/// Returns a serialization error if the schema cannot be encoded as JSON.
pub fn plugin_schema_json() -> Result<String, serde_json::Error> {
    let schema = json!({
        "manifest": crate::replen_plugins::MANIFEST_VERSION,
        "ui_document": 1,
        "automation": 1,
        "plugin_protocol": "jsonrpc-lines-v1",
        "signature_protocol": crate::replen_plugins::security::SIGNATURE_PROTOCOL,
        "registry_schema": crate::replen_plugins::registry::REGISTRY_SCHEMA,
        "registry_signature_protocol": crate::replen_plugins::registry::REGISTRY_SIGNATURE_PROTOCOL,
        "targets": crate::replen_plugins::all_targets().iter().map(|target| target.as_str()).collect::<Vec<_>>(),
        "runtime_capabilities": crate::replen_plugins::RUNTIME_CAPABILITIES,
        "ui_capabilities": crate::replen_plugins::UI_CAPABILITIES,
        "event_topics": crate::replen_plugins::EVENT_TOPICS,
        "command_contexts": crate::replen_plugins::COMMAND_CONTEXTS,
        "interception_points": crate::replen_plugins::INTERCEPTION_POINTS,
        "protected_interception_points": crate::replen_plugins::PROTECTED_INTERCEPTION_POINTS,
    });
    serde_json::to_string_pretty(&schema)
}

/// Render the schema as a JSON value for CLI consumers and tests.
///
/// # Errors
///
/// Returns a parse error if the rendered schema is not valid JSON.
pub fn plugin_schema() -> Result<Value, serde_json::Error> {
    serde_json::from_str(&plugin_schema_json()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_export_contains_closed_catalogs() {
        let Ok(schema) = plugin_schema() else {
            panic!("schema json parses");
        };
        assert_eq!(schema["manifest"], 2);
        assert_eq!(schema["ui_document"], 1);
        assert_eq!(schema["automation"], 1);
        assert_eq!(schema["plugin_protocol"], "jsonrpc-lines-v1");
        assert_eq!(
            schema["signature_protocol"],
            crate::replen_plugins::security::SIGNATURE_PROTOCOL
        );
        assert_eq!(schema["registry_schema"], "replen.registry.v1");
        assert_eq!(
            schema["registry_signature_protocol"],
            "replen-registry-signature-v1"
        );
        assert_eq!(
            schema["runtime_capabilities"],
            json!(crate::replen_plugins::RUNTIME_CAPABILITIES)
        );
        assert_eq!(
            schema["ui_capabilities"],
            json!(crate::replen_plugins::UI_CAPABILITIES)
        );
        assert_eq!(
            schema["event_topics"],
            json!(crate::replen_plugins::EVENT_TOPICS)
        );
        assert_eq!(schema["targets"], json!(["tui", "web", "gui"]));
        assert!(
            schema["interception_points"]
                .as_array()
                .is_some_and(|points| !points.is_empty())
        );
    }
}
