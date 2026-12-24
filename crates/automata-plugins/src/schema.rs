// SPDX-License-Identifier: MIT OR Apache-2.0
//! Versioned plugin SDK schema export shared with the host CLI and docs.
//!
//! The closed catalogs are rendered to one JSON document so plugin authors can
//! regenerate SDK constants and conformance fixtures without hand-copying lists.

use serde_json::{Value, json};

/// Render the versioned plugin/SDK schema matrix and closed catalogs.
#[must_use]
pub fn plugin_schema_json() -> String {
    let schema = json!({
        "manifest_legacy": crate::LEGACY_MANIFEST_VERSION,
        "manifest_current": crate::MANIFEST_VERSION,
        "ui_document": 1,
        "automation": 1,
        "plugin_protocol": "jsonrpc-lines-v1",
        "targets": crate::all_targets().iter().map(|target| target.as_str()).collect::<Vec<_>>(),
        "runtime_capabilities": crate::RUNTIME_CAPABILITIES,
        "ui_capabilities": crate::UI_CAPABILITIES,
        "event_topics": crate::EVENT_TOPICS,
        "command_contexts": crate::COMMAND_CONTEXTS,
        "interception_points": crate::INTERCEPTION_POINTS,
        "protected_interception_points": crate::PROTECTED_INTERCEPTION_POINTS,
    });
    serde_json::to_string_pretty(&schema).expect("schema serializes")
}

/// Render the schema as a JSON value for CLI consumers and tests.
#[must_use]
pub fn plugin_schema() -> Value {
    serde_json::from_str(&plugin_schema_json()).expect("schema json is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_export_contains_closed_catalogs() {
        let schema = plugin_schema();
        assert_eq!(schema["manifest_legacy"], 1);
        assert_eq!(schema["manifest_current"], 2);
        assert_eq!(schema["ui_document"], 1);
        assert_eq!(schema["automation"], 1);
        assert_eq!(schema["plugin_protocol"], "jsonrpc-lines-v1");
        assert_eq!(
            schema["runtime_capabilities"],
            json!(crate::RUNTIME_CAPABILITIES)
        );
        assert_eq!(schema["ui_capabilities"], json!(crate::UI_CAPABILITIES));
        assert_eq!(schema["event_topics"], json!(crate::EVENT_TOPICS));
        assert_eq!(schema["targets"], json!(["tui", "web", "gui"]));
        assert!(
            schema["interception_points"]
                .as_array()
                .is_some_and(|points| !points.is_empty())
        );
    }
}
