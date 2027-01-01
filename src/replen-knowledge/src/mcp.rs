//! The MCP adapter: the same capabilities, as a client discovers them.
//!
//! An MCP client is not a cell. It has no Python namespace, it cannot read
//! `help(ai.knowledge)`, and the only thing it knows about this host is what
//! `tools/list` told it. So the adapter is a renderer, not a second surface:
//! [`tools_list`] reads [`crate::replen_knowledge::tools::schemas`] and [`call`] goes through
//! [`Bridge::call`], which is the one door and the only caller of the registry.
//! There is no handler here, no argument validation here (only the
//! null-to-absent normalisation [`call`] documents) and no error code chosen
//! here - that is what makes "the same tools with the same error codes" a
//! property of the code rather than a promise in a comment.
//!
//! # Two payloads, one schema set
//!
//! `tools/list` answers `{"tools": [{name, description, inputSchema}]}`, with
//! `inputSchema` derived from [`CapabilitySchema`]'s parameters - the type
//! annotation, the `required` list and the parameter descriptions all come from
//! the same declaration the Python stub is generated from. A capability added to
//! [`crate::replen_knowledge::tools::schemas`] appears here the next time a client lists, with no
//! second declaration to edit.
//!
//! `tools/call` answers `{"content": [...], "structuredContent": ..., "isError":
//! bool}`. The structured content on success is the value the handler returned,
//! byte for byte the value a cell would have received; on a refusal it is the
//! [`crate::replen_bridge::ErrorEnvelope`]'s protocol object, the same
//! `CapabilityErrorObject` the REPL path gets, so `code`, `retryable` and
//! `details` are the same fields on both surfaces and a client can branch on
//! the code rather than on English.
//!
//! # What this is not
//!
//! Not a server. JSON-RPC framing, the initialize handshake, the protocol
//! version and the transport are `replen-mcp`'s (X7.6), and a second framer here
//! would be a second protocol implementation. This module renders the two
//! method payloads that carry the schema and the call, and the parity test in
//! this file is what proves that rendering carries nothing of its own.
//!
//! # Why `replen-mcp` should not grow shared types first
//!
//! The open question an earlier reading of `replen-knowledge` carried: should
//! `replen-mcp` declare the protocol types before an adapter renders
//! `tools/list`/`tools/call`? No. The tool list is a projection of the schema
//! table, and the schema table lives in `replen-bridge`; a type in `replen-mcp`
//! describing the same shape would be a third declaration of it beside the Rust
//! one and the generated Python one, which is the drift `stub_drift.rs` exists
//! to prevent. `replen-mcp` keeps the frame; this module keeps the payload; the
//! schema keeps the truth.

use crate::replen_bridge::{Bridge, CapabilitySchema, ErrorEnvelope, Parameter, ValueKind};
use crate::replen_kernel::capability::CallContext;
use crate::replen_kernel::protocol::CallEvent;
use serde_json::{Value, json};

/// The `tools/list` payload: every capability this host declares.
///
/// The bridge's whole table, not only the knowledge namespace: a client that
/// connects to this host is told what the host can do, and the adapter is not
/// the place to decide that one namespace is private. `description` is the
/// summary and the long help together, because a client has no `help()` and the
/// long help is where the rules that make a call succeed are written.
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
/// The request is the [`CallEvent`] built by the caller from the client's
/// request. Two normalisations happen here, and nowhere else:
///
/// - a `null` argument for an optional parameter is dropped before the bridge
///   sees it, because JSON has two spellings of "not supplied" - the absent key
///   and the explicit `null` - and the generated Python stub emits the absent
///   one. The bridge's typed validator refuses `null` for an `Integer`, so
///   without this the two surfaces would answer one request two ways. A
///   *required* parameter's `null` is left alone and refused by name.
/// - a refusal is projected with the id the bridge already wrote. The adapter
///   neither fills an empty one nor keeps a supplied one: `Bridge::call`
///   overwrites a handler's id with the call being answered, so the MCP frame
///   and the cell frame name the same call. A second fill here is how the two
///   surfaces would drift.
///
/// A refusal is not a transport error: MCP reports a tool that failed inside
/// the result, with `isError` set, which is why this returns a value in both
/// cases.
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
///
/// The schema names optionality in its `required` list, not in a `null` member
/// of the type, so this is the one place the second JSON spelling of "not
/// supplied" is mapped onto the first. A capability the bridge does not
/// declare, and an argument object that is not an object, are passed through:
/// the bridge owns those refusals.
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

/// A refusal, as MCP carries one: the sentence for a reader, the object for a
/// program, and the same fields the REPL path received.
#[must_use]
pub fn refused(envelope: &ErrorEnvelope) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("{}: {}", envelope.code, envelope.message)}],
        "structuredContent": {"error": envelope.to_object()},
        "isError": true,
    })
}

/// The one description field MCP has, from the two this tree keeps.
///
/// The summary is what `capability.list` shows and the docstring is what
/// `help()` shows; a client sees neither, so it gets both, summary first.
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
///
/// The type is the parameter's own kind, and optionality is the `required`
/// list's: the schema does **not** add `"null"` to an optional parameter,
/// because the bridge's typed validator does not accept `null` for an
/// `Integer` and a schema that advertised it would be advertising a value the
/// one validator refuses. An MCP client that sends `null` anyway is handled by
/// [`call`]'s normalisation; this type stays the contract.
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
    use std::time::Duration;

    use crate::replen_kernel::capability::{CallCancels, Determinism};
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallId, CellId};
    use crate::replen_permissions::{Action, Decision, Pattern, Policy, Rule, Scope};

    use crate::replen_knowledge::tools::{self, Knowledge};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The arguments every parity case passes, one entry per capability.
    ///
    /// The table is keyed by capability name, and the test below requires one
    /// entry per declared schema, so a capability added without a parity case
    /// is a red test rather than a silently narrower one. The keys are written
    /// out because an argument set is a statement about the answer, not
    /// something a schema can invent.
    fn cases() -> Vec<(&'static str, Value)> {
        vec![
            ("knowledge.context_for_task", json!({"query": "open store"})),
            (
                "knowledge.context_for_symbol",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            ("knowledge.symbol_search", json!({"query": "open"})),
            (
                "knowledge.symbol_get",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            (
                "knowledge.refs",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            (
                "knowledge.callers",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            (
                // `load` is the one that calls `open`: the other direction of
                // the same edge, so the two cases cannot both pass on an empty
                // graph.
                "knowledge.callees",
                json!({"project": "core", "key": "src/store.rs#Store::load"}),
            ),
            (
                "knowledge.impact",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            (
                "knowledge.notes_for_symbol",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            ("knowledge.index_status", json!({})),
            (
                "knowledge.tests_of",
                json!({"project": "core", "key": "src/store.rs#Store::open"}),
            ),
            (
                "knowledge.tests_for_diff",
                json!({"paths": ["core/src/store.rs"]}),
            ),
            (
                // The inverse of the case above: the test the selection finds.
                "knowledge.symbols_of",
                json!({"project": "core", "key": "tests/store.rs#store_reads"}),
            ),
        ]
    }

    /// The shared fixture, declared beside the namespace it exercises.
    fn fixture() -> Result<
        (
            crate::replen_testkit::TempDir,
            Knowledge,
            crate::replen_graph::SymbolRef,
        ),
        Box<dyn std::error::Error>,
    > {
        crate::replen_knowledge::tools::fixture::workspace()
    }

    fn context(cell: &CellId) -> Result<CallContext, Box<dyn std::error::Error>> {
        Ok(CallContext::new(
            cell.clone(),
            Deadline::after(Duration::from_secs(30)),
            std::sync::Arc::new(CallCancels::new()),
        ))
    }

    /// The one field two calls cannot agree on.
    ///
    /// A selection's `age_ms` is measured from the graph file's mtime and the
    /// clock at the call, so two calls a millisecond apart differ there and
    /// nowhere else. The parity comparison drops it and compares the graph's
    /// facts; `indexed_at_ms` stays, because that one is the graph's.
    fn without_age(mut payload: Value) -> Value {
        if let Some(object) = payload.as_object_mut() {
            object.remove("age_ms");
        }
        payload
    }

    fn request(
        name: &str,
        arguments: &Value,
        id: &str,
    ) -> Result<CallEvent, Box<dyn std::error::Error>> {
        Ok(CallEvent {
            id: CellId::new("cell-parity")?,
            call: CallId::new(id)?,
            capability: name.to_owned(),
            arguments: arguments.clone(),
            background: false,
        })
    }

    /// The capabilities that answer a list, and so must carry the fixture's row.
    const LISTS: &[&str] = &[
        "knowledge.context_for_task",
        "knowledge.context_for_symbol",
        "knowledge.symbol_search",
        "knowledge.refs",
        "knowledge.callers",
        "knowledge.callees",
        "knowledge.impact",
        "knowledge.notes_for_symbol",
        "knowledge.tests_of",
        "knowledge.tests_for_diff",
        "knowledge.symbols_of",
    ];

    /// The parity the item is about: one capability, two surfaces, one payload.
    ///
    /// For every capability in `cases`, the REPL path (`Bridge::call`, which is
    /// what a cell's frame reaches) and the MCP path (`call`, which is what a
    /// client's `tools/call` reaches) are driven with the same arguments, on one
    /// workspace and one bridge. The payloads must be equal; and where the
    /// capability refuses, the code must be equal too, which is why the refusal
    /// is part of the same comparison and not a second test that could pass on
    /// its own.
    ///
    /// The entry count is not written down: it is read from the bridge's own
    /// schema table, so a capability added to `tools::schemas` without a case
    /// here fails on `cases().len()` and names the missing capability.
    #[test]
    fn knowledge_parity_both_surfaces_answer_the_same_payload() -> TestResult {
        let (_dir, knowledge, _) = fixture()?;
        let mut bridge = Bridge::new()?;
        tools::declare(&mut bridge, &knowledge)?;
        let cell = CellId::new("cell-parity")?;
        let context = context(&cell)?;
        // The bridge declares its own built-ins beside this namespace, so the
        // comparison is scoped to `knowledge`: the bridge's count is not a
        // number this test may write down, and neither is the namespace's.
        let declared: Vec<String> = bridge
            .schemas()
            .filter(|schema| schema.namespace() == crate::replen_knowledge::tools::NAMESPACE)
            .map(|schema| schema.name.clone())
            .collect();
        let named: Vec<String> = cases().iter().map(|(name, _)| (*name).to_owned()).collect();
        assert_eq!(
            declared.len(),
            named.len(),
            "every declared capability needs a parity case: declared {declared:?}, cases {named:?}"
        );
        for (name, arguments) in cases() {
            assert!(
                declared.contains(&name.to_owned()),
                "the case `{name}` names a capability the bridge does not declare"
            );

            let mut repl_request = request(name, &arguments, "call-repl")?;
            let repl = bridge.call(&repl_request, &context);
            let repl_payload = match &repl {
                Ok(value) => value.clone(),
                Err(envelope) => json!({"error": envelope.to_object()}),
            };

            repl_request.call = CallId::new("call-mcp")?;
            let mcp = call(&mut bridge, &repl_request, &context);
            let mcp_payload = without_age(
                mcp.get("structuredContent")
                    .cloned()
                    .ok_or_else(|| format!("`{name}` answered no structured content"))?,
            );
            let repl_payload = without_age(repl_payload);
            // A parity that compared two identical refusals would prove
            // nothing about the answer, so every case here must succeed: the
            // arguments are the fixture's own facts. The refusal path is the
            // test below.
            assert_eq!(
                mcp.get("isError").and_then(Value::as_bool),
                Some(false),
                "`{name}` refused: {mcp_payload}"
            );
            // And a list that answered nothing would compare equal for the
            // wrong reason, so a list case must carry the row the fixture put
            // there.
            if LISTS.contains(&name) {
                let items = mcp_payload
                    .get("items")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("`{name}` answered no items"))?;
                assert!(
                    !items.is_empty(),
                    "`{name}` answered no items over the fixture"
                );
            }
            assert_eq!(
                mcp.get("isError").and_then(Value::as_bool),
                Some(repl.is_err()),
                "`{name}`: the two surfaces disagree about whether the call failed"
            );
            if repl.is_ok() {
                assert_eq!(
                    mcp_payload, repl_payload,
                    "`{name}`: the two surfaces answered different payloads"
                );
            }

            // The refusal is the half a client branches on: same code, same
            // retryable flag, same details, and each surface names the call it
            // answered. The bridge writes that id once, so the adapter
            // projects it rather than filling it.
            if let Err(envelope) = &repl {
                let structured = mcp
                    .get("structuredContent")
                    .and_then(|value| value.get("error"))
                    .ok_or_else(|| format!("`{name}` refused without an error object"))?;
                let expected = json!(envelope.to_object());
                for field in ["code", "message", "details", "retryable"] {
                    assert_eq!(
                        structured[field], expected[field],
                        "`{name}`: the refusal crossed differently on the two surfaces in `{field}`"
                    );
                }
                assert_eq!(
                    structured["correlation_id"],
                    json!("call-mcp"),
                    "`{name}`: the MCP refusal is not filled with its own call id"
                );
            }
        }
        Ok(())
    }

    /// Every declared capability appears in `tools/list`, with a schema a
    /// client can validate against.
    ///
    /// The count is the bridge's, not a literal: the property is "one entry per
    /// declared capability", and a literal would keep passing after the table
    /// grew.
    #[test]
    fn knowledge_parity_tools_list_covers_the_declared_table() -> TestResult {
        let (_dir, knowledge, _) = fixture()?;
        let mut bridge = Bridge::new()?;
        tools::declare(&mut bridge, &knowledge)?;

        let listing = tools_list(&bridge);
        let listed = listing["tools"]
            .as_array()
            .ok_or("`tools` is a list")?
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .ok_or("every tool has a name")
                    .map(str::to_owned)
            })
            .collect::<Result<Vec<String>, &str>>()?;
        let declared: Vec<String> = bridge.schemas().map(|schema| schema.name.clone()).collect();
        assert_eq!(listed.len(), bridge.schemas().count());
        for name in &declared {
            assert!(
                listed.contains(name),
                "`{name}` is declared and missing from tools/list"
            );
            let entry = listing["tools"]
                .as_array()
                .and_then(|tools| tools.iter().find(|tool| tool["name"] == json!(name)))
                .ok_or("the entry is there")?;
            let schema = entry["inputSchema"]
                .as_object()
                .ok_or("every tool has an input schema")?;
            assert_eq!(schema["type"], json!("object"));
            // The schema's own parameter list is the source: every parameter is
            // a property, and the required list is exactly the non-optional
            // ones. Reading the bridge's table here is what makes a hand-written
            // second schema impossible to smuggle in.
            let known = bridge
                .schemas()
                .find(|candidate| candidate.name == *name)
                .ok_or("the schema is declared")?;
            let properties = schema["properties"].as_object().ok_or("properties")?;
            assert_eq!(properties.len(), known.parameters.len(), "`{name}`");
            let required: Vec<&str> = schema["required"]
                .as_array()
                .ok_or("required")?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            for parameter in &known.parameters {
                assert!(
                    properties.contains_key(&parameter.name),
                    "`{name}`: `{}` is missing from inputSchema",
                    parameter.name
                );
                assert_eq!(
                    required.contains(&parameter.name.as_str()),
                    !parameter.optional,
                    "`{name}`: `{}` has the wrong required flag",
                    parameter.name
                );
                // Optionality is the `required` list's, not a `null` member of
                // the type: the bridge's validator refuses `null` for an
                // `Integer`, so a union here would advertise a value the one
                // validator refuses. `call` maps an explicit null onto the
                // absent key for clients that send it anyway.
                assert!(
                    properties[&parameter.name]["type"].is_string(),
                    "`{name}`: `{}` advertises a union type, not one JSON type",
                    parameter.name
                );
            }
        }
        Ok(())
    }

    /// An explicit `null` is the same request as an omitted optional key.
    ///
    /// Both spellings exist: the generated Python stub omits the key, and a
    /// JSON client may send `null`. The adapter drops the null before the
    /// bridge's typed validator sees it, so the MCP answer is the answer the
    /// omitted key gets, byte for byte. The raw bridge still refuses `null`,
    /// because that is where the typed check belongs and changing it is
    /// `replen-bridge`'s call, not this adapter's.
    #[test]
    fn knowledge_parity_explicit_null_is_the_omitted_key() -> TestResult {
        let (_dir, knowledge, _) = fixture()?;
        let mut bridge = Bridge::new()?;
        tools::declare(&mut bridge, &knowledge)?;
        let cell = CellId::new("cell-null")?;
        let context = context(&cell)?;
        let declared = tools::schemas()?;

        for (name, arguments) in cases() {
            let schema = declared
                .iter()
                .find(|schema| schema.name == name)
                .ok_or_else(|| format!("`{name}` has no schema"))?;
            let object = arguments
                .as_object()
                .ok_or_else(|| format!("`{name}` passes an object"))?;
            let mut nulled = object.clone();
            let mut has_optional = false;
            for parameter in &schema.parameters {
                if parameter.optional {
                    has_optional = true;
                    nulled.insert(parameter.name.clone(), Value::Null);
                }
            }
            let nulled = Value::Object(nulled);

            let null_call = call(&mut bridge, &request(name, &nulled, "call-null")?, &context);
            assert_eq!(
                null_call.get("isError").and_then(Value::as_bool),
                Some(false),
                "`{name}` with an explicit null refused: {}",
                null_call["structuredContent"]
            );
            let omitted = call(
                &mut bridge,
                &request(name, &arguments, "call-omitted")?,
                &context,
            );
            if name == "knowledge.symbol_search" {
                println!("explicit null: {}", null_call["structuredContent"]);
                println!("omitted key:   {}", omitted["structuredContent"]);
            }
            assert_eq!(
                without_age(null_call["structuredContent"].clone()),
                without_age(omitted["structuredContent"].clone()),
                "`{name}`: an explicit null and an omitted key answered differently"
            );

            if has_optional {
                let envelope = bridge
                    .call(&request(name, &nulled, "call-raw")?, &context)
                    .err()
                    .ok_or_else(|| format!("`{name}`: the bridge accepted an explicit null"))?;
                assert_eq!(
                    envelope.code,
                    crate::replen_bridge::ErrorCode::ToolInvalidArgument,
                    "`{name}`: the bridge refused an explicit null with the wrong code"
                );
            }
        }

        // The other surface's spelling of "not supplied": the generated Python
        // stub splices an optional argument in only when it is not None, so the
        // stub and the MCP normalization are the same statement about `null`.
        let generated = crate::replen_bridge::stub::generated(&bridge);
        let stub = generated
            .iter()
            .find(|file| file.path == std::path::Path::new("knowledge.py"))
            .ok_or("the bridge declares no generated knowledge stub")?;
        let line = stub
            .contents
            .lines()
            .find(|line| line.contains("return _call(\"knowledge.symbol_search\""))
            .ok_or("the stub has no symbol_search call")?;
        assert!(
            line.contains("if budget_tokens is None"),
            "the generated stub does not omit an unset budget: {line}"
        );
        println!("python stub:   {line}");
        Ok(())
    }

    /// A refusal crosses the MCP surface with the code the REPL surface gave.
    ///
    /// The parity test above covers this on the success cases it has; this one
    /// makes the refusal a case of its own, with an argument that cannot
    /// succeed, so the assertion fails if `refused` ever rebuilds the envelope
    /// instead of projecting it. The correlation id is the bridge's, from the
    /// call being answered; the frame the adapter produces must still pass the
    /// kernel's own validation.
    #[test]
    fn knowledge_parity_a_refusal_keeps_its_code() -> TestResult {
        let (_dir, knowledge, _) = fixture()?;
        let mut bridge = Bridge::new()?;
        tools::declare(&mut bridge, &knowledge)?;
        let cell = CellId::new("cell-refusal")?;
        let context = context(&cell)?;
        let unknown = json!({"project": "core", "key": "src/store.rs#Nothing"});
        let mut event = request("knowledge.symbol_get", &unknown, "call-refusal")?;

        let repl = bridge.call(&event, &context);
        let envelope = repl.err().ok_or("an unknown symbol was answered")?;
        assert_eq!(envelope.code.as_str(), "tool.failed");

        event.call = CallId::new("call-refusal-mcp")?;
        let mcp = call(&mut bridge, &event, &context);
        assert_eq!(mcp["isError"], json!(true));
        let object = &mcp["structuredContent"]["error"];
        let expected = json!(envelope.to_object());
        for field in ["code", "message", "details", "retryable"] {
            assert_eq!(
                object[field], expected[field],
                "the refusal changed in `{field}` on the way to MCP"
            );
        }
        assert_eq!(
            object["correlation_id"],
            json!("call-refusal-mcp"),
            "the MCP refusal is not filled with its own call id"
        );
        let frame: crate::replen_kernel::protocol::CapabilityErrorObject =
            serde_json::from_value(object.clone())?;
        frame.validate()?;
        Ok(())
    }

    /// A real tool's refusal over MCP names the call it answers, and the next
    /// call answers.
    ///
    /// The refusal is produced by the policy, not by the adapter: a workspace
    /// rule denies `vault.read`, so `knowledge.notes_for_symbol` returns the
    /// handler's `permission.denied` and the bridge writes the id. The next
    /// request is a knowledge call the same rule allows, which is what makes
    /// the refusal an answer rather than a teardown.
    #[test]
    fn knowledge_mcp_a_refusal_names_the_call_and_the_next_call_answers() -> TestResult {
        let (_dir, knowledge, open) = fixture()?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::VaultRead,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let knowledge = knowledge.with_policy(policy);
        let mut bridge = Bridge::new()?;
        tools::declare(&mut bridge, &knowledge)?;
        let cell = CellId::new("cell-mcp-denied")?;
        let context = context(&cell)?;

        let denied = call(
            &mut bridge,
            &request(
                "knowledge.notes_for_symbol",
                &json!({"project": "core", "key": open.key()}),
                "call-mcp-1",
            )?,
            &context,
        );
        assert_eq!(denied["isError"], json!(true), "{denied}");
        let error = &denied["structuredContent"]["error"];
        assert_eq!(error["code"], json!("permission.denied"), "{denied}");
        assert_eq!(
            error["correlation_id"],
            json!("call-mcp-1"),
            "the refusal must name the request it answers: {denied}"
        );
        assert_eq!(
            error["details"]["action"],
            json!("vault.read"),
            "the refusal must name the action the policy decided: {denied}"
        );

        // A refusal is an answer, not a teardown: the same server answers the
        // next request, so the client can act on the refusal and carry on.
        let next = call(
            &mut bridge,
            &request(
                "knowledge.symbol_search",
                &json!({"query": "open"}),
                "call-mcp-2",
            )?,
            &context,
        );
        assert_eq!(next["isError"], json!(false), "{next}");
        assert!(
            next["structuredContent"]["items"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "the next call answered no items: {next}"
        );
        Ok(())
    }

    /// A handler that supplies its own id cannot name the wrong call over MCP.
    ///
    /// The capability is declared and called through `tools/call`, and its
    /// handler builds a `permission.denied` envelope naming an older call. The
    /// bridge overwrites the id from the invoke it is answering, so the
    /// adapter projects the call's id and never the handler's. Without this,
    /// removing the adapter's fill would only move the second writer into the
    /// handler.
    #[test]
    fn knowledge_mcp_the_calls_id_wins_over_a_handlers() -> TestResult {
        let mut bridge = Bridge::new()?;
        bridge.declare(
            CapabilitySchema::new(
                "test.refuse",
                Determinism::Nondeterministic,
                "A refusal that carries an id of its own.",
            )?,
            Box::new(|_arguments: &Value, _context: &CallContext| {
                Err(ErrorEnvelope::new(
                    crate::replen_bridge::ErrorCode::PermissionDenied,
                    "write denied by the test handler".to_owned(),
                    json!({"action": "fs.write"}),
                    "call-stale",
                ))
            }),
        )?;
        let cell = CellId::new("cell-mcp-wrong-id")?;
        let context = context(&cell)?;

        let answer = call(
            &mut bridge,
            &request("test.refuse", &json!({}), "call-current")?,
            &context,
        );
        assert_eq!(answer["isError"], json!(true), "{answer}");
        let error = &answer["structuredContent"]["error"];
        assert_eq!(
            error["code"],
            json!("permission.denied"),
            "the handler's refusal was rebuilt: {answer}"
        );
        assert_eq!(
            error["correlation_id"],
            json!("call-current"),
            "the answer's id must win over the handler's: {answer}"
        );
        Ok(())
    }
}
