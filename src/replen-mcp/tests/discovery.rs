//! Discovery: the index, the schema on demand, and the dead server's own tools.
//!
//! 1. forty tools with fat schemas add no schema bytes to the catalog, which is
//!    the token property `SPEC.md` 6 mechanism 3 names;
//! 2. the chosen tool's schema is reachable, and only through the index;
//! 3. the catalog carries `server`, `name`, `description` and `destructive`, and
//!    nothing else;
//! 4. search is a case-insensitive substring match over the name and the
//!    description, in the server's order;
//! 5. a tool that declares nothing is destructive (MCP's annotation default), and
//!    a read-only tool is not;
//! 6. a dead server degrades its own tools only.

#[path = "support/call_result.rs"]
mod call_result;
#[path = "support/gate.rs"]
mod gate;
#[path = "support/scripted.rs"]
mod scripted;

use call_result::call_result;
use gate::RecorderGate;
use replen_base::replen_mcp::{Basis, Client, Health, McpError, Servers, ToolIndex, Verdict};
use scripted::{ScriptedTransport, info_result, tools_result};
use serde_json::{Value, json};

/// Forty tools, each with a schema big enough that injecting it would show.
fn forty() -> Vec<Value> {
    (0..40)
        .map(|index| {
            json!({
                "name": format!("tool_{index}"),
                "description": format!("Does thing number {index} with a long enough sentence."),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "A path to read or write, resolved against the workspace root."},
                        "mode": {"type": "string", "enum": ["read", "write", "append"], "description": "What to do with the path."},
                        "recursive": {"type": "boolean", "description": "Whether to descend into directories."},
                        "limit": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "How many entries to return at most."},
                        "follow_symlinks": {"type": "boolean", "description": "Whether a link is followed to its target."},
                    },
                    "required": ["path"],
                    "additionalProperties": false,
                },
                "annotations": {"readOnlyHint": true},
            })
        })
        .collect()
}

#[test]
fn discovery_forty_tools_add_no_schema_to_the_catalog() -> Result<(), Box<dyn std::error::Error>> {
    let tools = forty();
    let mut index = ToolIndex::new();
    index.extend("big", &tools)?;
    assert_eq!(index.len(), 40);

    let catalog = index.catalog().to_string();
    assert!(!catalog.contains("inputSchema"), "{catalog}");
    assert!(!catalog.contains("properties"), "{catalog}");
    assert!(!catalog.contains("recursive"), "{catalog}");
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or_default();
        assert!(catalog.contains(name), "{name} is missing from the catalog");
    }

    // The measurement: the catalog is the tool list with every schema dropped,
    // so what a request carries is a fraction of what eager schemas would cost.
    let full = json!({"tools": tools}).to_string();
    assert!(
        catalog.len() * 4 < full.len(),
        "catalog {} bytes against a full tool list of {} bytes",
        catalog.len(),
        full.len()
    );

    // And the one schema that was chosen is there.
    let chosen = index
        .schema("big", "tool_7")
        .ok_or("the chosen tool's schema is not reachable")?;
    assert_eq!(chosen["properties"]["mode"]["enum"][0], json!("read"));
    Ok(())
}

#[test]
fn discovery_the_catalog_carries_four_fields_and_no_more() -> Result<(), Box<dyn std::error::Error>>
{
    let mut index = ToolIndex::new();
    index.extend(
        "stand-in",
        &tools_result()["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    )?;
    let catalog = index.catalog();
    let entries = catalog["tools"].as_array().ok_or("no tools array")?;
    assert_eq!(entries.len(), 2);
    for entry in entries {
        let mut keys: Vec<&str> = entry
            .as_object()
            .ok_or("an entry is not an object")?
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["description", "destructive", "name", "server"]);
    }
    assert_eq!(entries[0]["server"], json!("stand-in"));
    Ok(())
}

#[test]
fn discovery_search_matches_the_name_and_the_description() -> Result<(), Box<dyn std::error::Error>>
{
    let mut index = ToolIndex::new();
    index.extend("big", &forty())?;
    assert_eq!(index.search("tool_3").len(), 11);
    assert_eq!(index.search("TOOL_39").len(), 1);
    assert_eq!(index.search("number 12").len(), 1);
    assert!(index.search("nothing matches this").is_empty());
    // The order is the server's, so two searches agree.
    let first: Vec<&str> = index
        .search("tool_")
        .iter()
        .map(|entry| entry.name())
        .collect();
    let second: Vec<&str> = index
        .search("tool_")
        .iter()
        .map(|entry| entry.name())
        .collect();
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn discovery_silence_is_destructive_and_read_only_is_not() -> Result<(), Box<dyn std::error::Error>>
{
    let mut index = ToolIndex::new();
    index.extend(
        "stand-in",
        &tools_result()["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    )?;
    let echo = index.get("stand-in", "echo").ok_or("echo is missing")?;
    let write = index
        .get("stand-in", "write_note")
        .ok_or("write_note is missing")?;
    assert!(!echo.destructive());
    assert!(write.destructive());

    // `destructiveHint: false` is an explicit declaration and it holds.
    let mut explicit = ToolIndex::new();
    explicit.extend(
        "stand-in",
        &[json!({"name": "peek", "annotations": {"destructiveHint": false}})],
    )?;
    assert!(
        !explicit
            .get("stand-in", "peek")
            .ok_or("peek is missing")?
            .destructive()
    );
    Ok(())
}

#[test]
fn discovery_a_dead_server_degrades_its_own_tools_only() -> Result<(), Box<dyn std::error::Error>> {
    let (live_gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (live_transport, _sent) =
        ScriptedTransport::pair("live", vec![info_result(), tools_result(), call_result()]);
    let mut live = Client::new("live", live_transport, live_gate);
    live.initialize()?;
    live.discover()?;

    let (dead_gate, _seen) = RecorderGate::pair(Verdict::allow(Basis::Rule));
    let (dead_transport, _sent) =
        ScriptedTransport::pair("dead", vec![info_result(), tools_result()]);
    let mut dead = Client::new("dead", dead_transport, dead_gate);
    dead.initialize()?;
    dead.discover()?;
    // The ping has no scripted reply, so the server is dead from here on.
    assert!(dead.ping().is_err());
    assert_eq!(dead.health(), Health::Dead);

    let mut servers = Servers::new();
    servers.add(dead);
    servers.add(live);

    let error = servers
        .call("dead", "echo", &json!({}))
        .err()
        .ok_or("a dead server answered")?;
    assert!(matches!(error, McpError::Unavailable { .. }), "{error:?}");
    assert_eq!(error.server(), "dead");

    let answer = servers.call("live", "echo", &json!({}))?;
    assert_eq!(answer["isError"], json!(false));

    // Both servers' tools are still in the catalog: a dead server costs its own
    // calls, not the session's catalog.
    let catalog = servers.catalog();
    let entries = catalog["tools"].as_array().ok_or("no tools array")?;
    assert_eq!(entries.len(), 4);
    assert_eq!(servers.health("dead"), Some(Health::Dead));
    assert_eq!(servers.health("live"), Some(Health::Running));
    Ok(())
}
