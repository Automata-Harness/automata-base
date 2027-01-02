//! The MCP adapter: the same capabilities, rendered for a client.
//!
//! An MCP client is not a cell. It has no `ai.research` namespace and no
//! `help(ai.research)`; the only thing it knows is what `tools/list` said. This
//! module renders that list from [`crate::replen_research::tools::schemas`] and routes
//! `tools/call` through [`crate::replen_bridge::Bridge::call`], which is the one door and
//! the only caller of the registry. There is no handler here, no argument
//! validation here beyond the null-to-absent normalisation [`call`] documents,
//! and no error code chosen here: a capability added to the schema table appears
//! to an MCP client with no second declaration to edit.
//!
//! That is what "keep an MCP adapter" means in this item. It is not a second
//! server: the transport is `replen-mcp`'s, and this module is a projection of a
//! table that already exists. The reference server's `rmcp` `#[tool]` surface is
//! not taken - it is a second declaration of the same four capabilities, and the
//! schema table is the one this tree generates both surfaces from.

use crate::replen_bridge::{Bridge, CapabilitySchema, ErrorEnvelope, Parameter, ValueKind};
use crate::replen_kernel::capability::CallContext;
use crate::replen_kernel::protocol::CallEvent;
use serde_json::{Value, json};

/// The `tools/list` payload: every capability the bridge declares.
#[must_use]
pub fn tools_list(bridge: &Bridge) -> Value {
    json!({
        "tools": bridge.schemas().map(tool).collect::<Vec<Value>>(),
    })
}

/// One `tools/list` entry: the name, the help and the argument schema.
#[must_use]
pub fn tool(schema: &CapabilitySchema) -> Value {
    json!({
        "name": schema.name,
        "description": description(schema),
        "inputSchema": input_schema(schema),
    })
}

/// The `tools/call` payload for one call.
///
/// A refusal is not a transport error: MCP reports a tool that failed inside
/// the result, with `isError` set, so both success and refusal return a value.
/// The structured content is the same object the bridge would hand a cell, and
/// the refusal's `error` is the same envelope, so a client branches on `code`
/// rather than on a sentence.
#[must_use]
pub fn call(bridge: &mut Bridge, request: &CallEvent, context: &CallContext) -> Value {
    let request = normalized(bridge, request);
    match bridge.call(&request, context) {
        Ok(value) => json!({
            "content": [{"type": "text", "text": value.to_string()}],
            "structuredContent": value,
            "isError": false,
        }),
        Err(envelope) => refused(&envelope),
    }
}

/// The same request with an explicitly-null optional argument left out.
fn normalized(bridge: &Bridge, request: &CallEvent) -> CallEvent {
    let mut request = request.clone();
    let Some(schema) = bridge
        .schemas()
        .find(|schema| schema.name == request.capability)
    else {
        return request;
    };
    let Some(arguments) = request.arguments.as_object_mut() else {
        return request;
    };
    for parameter in &schema.parameters {
        if parameter.optional && arguments.get(&parameter.name) == Some(&Value::Null) {
            arguments.remove(&parameter.name);
        }
    }
    request
}

/// A refusal, as MCP carries one.
#[must_use]
pub fn refused(envelope: &ErrorEnvelope) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("{}: {}", envelope.code, envelope.message)}],
        "structuredContent": {"error": envelope.to_object()},
        "isError": true,
    })
}

/// The one description field MCP has, from the two this tree keeps.
fn description(schema: &CapabilitySchema) -> String {
    if schema.docstring.is_empty() {
        return schema.summary.clone();
    }
    format!("{}\n\n{}", schema.summary, schema.docstring)
}

/// The JSON Schema a client validates its arguments against.
fn input_schema(schema: &CapabilitySchema) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for parameter in &schema.parameters {
        properties.insert(parameter.name.clone(), property(parameter));
        if !parameter.optional {
            required.push(json!(parameter.name));
        }
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// One argument's JSON Schema fragment.
fn property(parameter: &Parameter) -> Value {
    let kind = json_type(parameter.kind).unwrap_or("object");
    json!({"type": kind, "description": parameter.description})
}

/// The JSON Schema type of one parameter, or `None` for the any-value kind.
const fn json_type(kind: ValueKind) -> Option<&'static str> {
    match kind {
        ValueKind::Any => None,
        ValueKind::String => Some("string"),
        ValueKind::Integer => Some("integer"),
        ValueKind::Number => Some("number"),
        ValueKind::Boolean => Some("boolean"),
        ValueKind::Object => Some("object"),
        ValueKind::Array => Some("array"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_research::tools::{self, Research};

    #[test]
    fn the_list_carries_each_schema_and_no_second_declaration()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let research = Research::declared(".")?;
        tools::declare(&mut bridge, &research)?;
        let listed = tools_list(&bridge);
        let tools = listed["tools"].as_array().ok_or("tools")?;
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .filter(|name| name.starts_with("research."))
            .collect();
        assert_eq!(names.len(), 4, "the whole namespace is listed: {names:?}");
        for name in &names {
            let entry = tools
                .iter()
                .find(|tool| tool["name"] == json!(name))
                .ok_or("listed tool")?;
            assert!(
                entry["inputSchema"]["properties"].is_object(),
                "`{name}` has an argument schema"
            );
        }
        Ok(())
    }

    #[test]
    fn a_refusal_keeps_the_code_the_cell_would_see() {
        let envelope = crate::replen_research::error::ResearchError::NotFound {
            detail: "nothing".to_owned(),
        }
        .to_envelope();
        let payload = refused(&envelope);
        assert_eq!(payload["isError"], Value::Bool(true));
        assert_eq!(payload["structuredContent"]["error"]["code"], "tool.failed");
    }
}
