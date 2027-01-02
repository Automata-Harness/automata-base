//! `ai.lsp`: the language-server capabilities, declared once.
//!
//! Nine position/document tools and `server_status`. Every schema is declared
//! here, the handler is chosen here, and [`crate::replen_lsp::mcp`] renders the same table
//! for an external client, so the REPL and MCP surfaces cannot answer
//! differently.
//!
//! Every capability is `Nondeterministic`: it reads a file, a process or a
//! server that may change between two calls, and a deterministic declaration
//! would let the registry memoize the first answer for the rest of the kernel.
//! The only deterministic-looking call, `server_status`, reports running
//! sessions and a trust record; it is world state too.
//!
//! Every capability names its `language`. No handler looks at a file's
//! extension, because a guessed backend answers a question nobody asked. A
//! caller that does not know the language gets `tool.invalid_argument` naming
//! the parameter, not a plausible wrong server.
//!
//! A request to a server may take longer than the cell that asked for it:
//! diagnostics over a large workspace, a rename across a crate, a call
//! hierarchy walk. Those nine calls are `optional` deferrable, so a cell may
//! pass `background=True` and wait in a later cell. `server_status` is not: it
//! starts no server and answers in milliseconds, which is the shape of a
//! capability that must stay in the cell.
//!
//! Positions are 1-based. The conversion to LSP's zero-based offsets happens
//! once, in [`crate::replen_lsp::session`], and the conversion back happens once, in
//! [`crate::replen_lsp::normalize`].

use std::path::Path;
use std::sync::Arc;

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorEnvelope, NativeHandler, ValueKind,
};
use crate::replen_errors::ErrorCode;
use crate::replen_kernel::capability::{CallContext, Deferral, Determinism};
use serde_json::{Value, json};

use crate::replen_lsp::client::{
    Deferred, DocumentRequest, HierarchyRequest, Lsp, PositionRequest, RenameRequest,
};
use crate::replen_lsp::error::LspError;

/// The namespace half of every capability name.
pub const NAMESPACE: &str = "lsp";

/// The determinism every capability here declares.
const DETERMINISM: Determinism = Determinism::Nondeterministic;

/// The hand-written prompt for the `ai.lsp` namespace.
const MODULE_PROMPT: &str = r#"### ai.lsp
Namespace: ai.lsp
Available tools: definition, references, implementation, hover, symbols, diagnostics, code_actions, rename, call_hierarchy, server_status

Purpose:
  Query configured language servers for navigation, hover, symbols, diagnostics, code actions, rename plans, call hierarchies and server selection.

When to use / when not to use:
  Use for semantic language-server questions at a 1-based position, document diagnostics or symbols, rename planning, call hierarchies, or server selection. Not for plain text reading/search or applying edits: rename and code_actions only return plans.

How to use:
  Every request tool requires file and language; language is the LSP language id, never inferred from the path. Position tools (definition, references, implementation, hover, code_actions, rename, call_hierarchy) also require 1-based line and character; rename adds new_name; call_hierarchy's optional direction is incoming (default) or outgoing. symbols and diagnostics take file, language and optional server. Optional server names an alternative; empty means default. server_status takes only optional language. Examples:
  ai.lsp.definition(file="src/lib.rs", line=12, character=5, language="rust")
  job = ai.lsp.rename(file="src/lib.rs", line=12, character=5, new_name="count", language="rust", background=True)
  job.wait()  # later cell
  The nine request tools accept background=True and return a job handle; server_status stays foreground. Request results add server, language and fallbacks to locations, contents/range, symbols, diagnostics, actions, edit or direction/items. server_status returns workspace, registry, languages, proposals, sessions and fallbacks, and starts no server.

Good practices:
- Pass language explicitly; place 1-based line/character on the identifier.
- Check diagnostics settled, bound_ms, elsewhere and cached before treating a file as clean.
- Inspect locations and edit plans; do any write yourself under policy.
- Use server_status to inspect selection or why a candidate lost.

Bad practices:
- Do not guess language from an extension or pass line=0/character=0.
- Do not treat an unsettled empty diagnostics list as clean.
- Do not expect rename or code_actions to modify files.
- Do not retry a typed refusal blindly; read lsp_code and details.

Limits and refusals:
  Diagnostics wait a settle window; settled=false means no publication arrived. symbols on a not-yet-indexed file returns an empty list. Empty references or hover are successful answers; unadvertised implementation is a typed refusal. Missing or wrongly typed arguments return tool.invalid_argument naming the parameter. Selection failures return tool.failed with details.lsp_code (e.g. lsp-no-server, lsp-missing-tool, lsp-unknown-server) plus candidate/known details; refused trust returns trust.not_accepted with lsp-trust-refused."#;

/// The capability table.
///
/// # Errors
///
/// [`crate::replen_bridge::SchemaError`] when one of the constant declarations is not a
/// valid capability: a name that is not `namespace.member`, or a parameter that
/// is not a Python identifier or is declared twice. The declarations are
/// constants, so a failure is a bug in them.
pub fn schemas() -> Result<Vec<CapabilitySchema>, crate::replen_bridge::SchemaError> {
    Ok(vec![
        position(
            "lsp.definition",
            "Find the definition of the symbol at a 1-based position.",
            "Returns `locations`: each a `path`, a 1-based `line`/`character` and an end \
             position. The `language` is required and is never inferred from the file; \
             `server` names the alternative when a language has more than one configured \
             server. A server that fails to start falls through to the next candidate and \
             the result's `fallbacks` says so.",
        )?,
        position(
            "lsp.references",
            "Find the references to the symbol at a 1-based position.",
            "Returns `locations` in the same shape as `lsp.definition`, including the \
             declaration. The position must be on the identifier; a server that answers \
             nothing returns an empty list, which is not an error.",
        )?,
        position(
            "lsp.implementation",
            "Find the implementations of the symbol at a 1-based position.",
            "Returns `locations` for `textDocument/implementation`. A server that does not \
             advertise the capability answers a typed refusal rather than an empty success.",
        )?,
        position(
            "lsp.hover",
            "Read the hover text at a 1-based position.",
            "Returns `contents` (the server's own hover payload) and the token's `range`, \
             converted to 1-based positions. A position with no token is a successful \
             answer with empty contents, not a refusal.",
        )?,
        document(
            "lsp.symbols",
            "List a file's symbols.",
            "Returns `symbols`, recursively: each carries `name`, `kind`, `detail`, its 1-based \
             `range` and `selection_range`, and its `children`. A file the server has not \
             indexed yet answers an empty list.",
        )?,
        document(
            "lsp.diagnostics",
            "Read the diagnostics a server has published for a file.",
            "Diagnostics are notifications, so this waits on the server's publication for the \
             settle window. `settled` is false when the window closed without one; an \
             unsettled empty `diagnostics` list must not be read as a clean file. `bound_ms` \
             is the window that was waited, so an unsettled answer carries the bound it \
             waited. `elsewhere` is how many error-severity diagnostics the server published \
             for other files: the list is the file that was asked about, and the rest is a \
             count. `cached` says the answer came from an earlier publication because the \
             file did not move.",
        )?,
        position(
            "lsp.code_actions",
            "List the code actions a server offers at a 1-based position.",
            "Returns `actions` with a title, a kind, whether it is preferred, an optional \
             command and the `edit` the action would make. The edit's ranges are 1-based; \
             nothing is applied and no file is written.",
        )?,
        rename_schema()?,
        call_hierarchy_schema()?,
        server_status_schema()?,
    ])
}

/// The `lsp.rename` schema.
fn rename_schema() -> Result<CapabilitySchema, crate::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(
        "lsp.rename",
        DETERMINISM,
        "Plan a rename at a 1-based position; nothing is written.",
    )?
    .deferring(Deferral::Optional)
    .cancellable()
    .described(
        "Returns the `edit` a rename would make: `files`, each with a `path` and its text \
             edits, every range 1-based. This capability does not apply the edit; a caller \
             that writes the file owns the write and its policy.",
    )
    .parameter(
        "file",
        ValueKind::String,
        "The source file, relative to the workspace or absolute.",
    )?
    .parameter(
        "line",
        ValueKind::Integer,
        "The 1-based line of the identifier.",
    )?
    .parameter(
        "character",
        ValueKind::Integer,
        "The 1-based character of the identifier.",
    )?
    .parameter(
        "new_name",
        ValueKind::String,
        "The identifier the rename would produce.",
    )?
    .parameter(
        "language",
        ValueKind::String,
        "The LSP language id; never inferred from the path.",
    )?
    .optional_parameter(
        "server",
        ValueKind::String,
        "An explicit server name; empty means the default.",
    )?
    .returns("dict", "`edit` with the 1-based text edits."))
}

/// The `lsp.call_hierarchy` schema.
fn call_hierarchy_schema() -> Result<CapabilitySchema, crate::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(
        "lsp.call_hierarchy",
        DETERMINISM,
        "List incoming or outgoing calls at a 1-based position.",
    )?
    .deferring(Deferral::Optional)
    .cancellable()
    .described(
        "Prepares the call hierarchy at the position and walks one direction. `direction` \
             is `incoming` (callers) or `outgoing` (callees); the default is `incoming`. Each \
             item names the related symbol, its file and 1-based selection range, and the \
             `from_ranges` the edge carries.",
    )
    .parameter(
        "file",
        ValueKind::String,
        "The source file, relative to the workspace or absolute.",
    )?
    .parameter(
        "line",
        ValueKind::Integer,
        "The 1-based line of the symbol.",
    )?
    .parameter(
        "character",
        ValueKind::Integer,
        "The 1-based character of the symbol.",
    )?
    .parameter(
        "language",
        ValueKind::String,
        "The LSP language id; never inferred from the path.",
    )?
    .optional_parameter(
        "direction",
        ValueKind::String,
        "`incoming` (default) or `outgoing`.",
    )?
    .optional_parameter(
        "server",
        ValueKind::String,
        "An explicit server name; empty means the default.",
    )?
    .returns("dict", "`direction` and the related `items`."))
}

/// The `lsp.server_status` schema.
fn server_status_schema() -> Result<CapabilitySchema, crate::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(
        "lsp.server_status",
        DETERMINISM,
        "Report the registry, the chosen server per language and every candidate that lost.",
    )?
    .described(
        "Answers the registry's three layers, the selection per language (the chosen \
             entry, its layer and the reason), every candidate with its reason, the recorded \
             proposals with their source and state, and the live sessions. It starts no \
             server: an idle workspace reports no sessions rather than paying to create one.",
    )
    .optional_parameter(
        "language",
        ValueKind::String,
        "Limit the selection report to one language id.",
    )?
    .returns("dict", "The registry, selections, proposals and sessions."))
}

/// A position-bearing schema with the five parameters the surface shares.
fn position(
    name: &str,
    summary: &str,
    docstring: &str,
) -> Result<CapabilitySchema, crate::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(name, DETERMINISM, summary)?
        .deferring(Deferral::Optional)
        .cancellable()
        .described(docstring)
        .parameter(
            "file",
            ValueKind::String,
            "The source file, relative to the workspace or absolute.",
        )?
        .parameter("line", ValueKind::Integer, "The 1-based line.")?
        .parameter("character", ValueKind::Integer, "The 1-based character.")?
        .parameter(
            "language",
            ValueKind::String,
            "The LSP language id; never inferred from the path.",
        )?
        .optional_parameter(
            "server",
            ValueKind::String,
            "An explicit server name; empty means the default.",
        )?
        .returns(
            "dict",
            "The answer's locations or text, with `server` and `fallbacks`.",
        ))
}

/// A document-bearing schema: symbols and diagnostics.
fn document(
    name: &str,
    summary: &str,
    docstring: &str,
) -> Result<CapabilitySchema, crate::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(name, DETERMINISM, summary)?
        .deferring(Deferral::Optional)
        .cancellable()
        .described(docstring)
        .parameter(
            "file",
            ValueKind::String,
            "The source file, relative to the workspace or absolute.",
        )?
        .parameter(
            "language",
            ValueKind::String,
            "The LSP language id; never inferred from the path.",
        )?
        .optional_parameter(
            "server",
            ValueKind::String,
            "An explicit server name; empty means the default.",
        )?
        .returns(
            "dict",
            "The file's symbols or diagnostics, with `server` and `fallbacks`.",
        ))
}

/// Declare every `lsp.*` capability on one bridge.
///
/// # Errors
///
/// [`DeclareError`] when a schema is refused by the bridge or a declared name
/// has no handler in this table.
pub fn declare(bridge: &mut Bridge, lsp: &Arc<Lsp>) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, Arc::clone(lsp)).ok_or_else(|| {
            DeclareError::Schema(crate::replen_bridge::SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("lsp", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, lsp: Arc<Lsp>) -> Option<NativeHandler> {
    Some(match name {
        "lsp.definition" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = position_request(arguments)?;
            let deferred = deferred(context);
            lsp.definition_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.references" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = position_request(arguments)?;
            let deferred = deferred(context);
            lsp.references_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.implementation" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = position_request(arguments)?;
            let deferred = deferred(context);
            lsp.implementation_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.hover" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = position_request(arguments)?;
            let deferred = deferred(context);
            lsp.hover_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.symbols" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = document_request(arguments)?;
            let deferred = deferred(context);
            lsp.symbols_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.diagnostics" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = document_request(arguments)?;
            let deferred = deferred(context);
            lsp.diagnostics_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.code_actions" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let request = position_request(arguments)?;
            let deferred = deferred(context);
            lsp.code_actions_with(&request, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.rename" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let position = position_request(arguments)?;
            let new_name = text(arguments, "new_name")?;
            let deferred = deferred(context);
            lsp.rename_with(&RenameRequest { position, new_name }, Some(&deferred))
                .map_err(|error| envelope(&error))
        }),
        "lsp.call_hierarchy" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let position = position_request(arguments)?;
            let direction = optional_text(arguments, "direction")?.unwrap_or("incoming");
            let deferred = deferred(context);
            lsp.call_hierarchy_with(
                &HierarchyRequest {
                    position,
                    direction,
                },
                Some(&deferred),
            )
            .map_err(|error| envelope(&error))
        }),
        "lsp.server_status" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            lsp.server_status(optional_text(arguments, "language")?)
                .map_err(|error| envelope(&error))
        }),
        _ => return None,
    })
}

/// The cancellation handle for one call, attached to its job when it has one.
///
/// A synchronous call gets a handle nobody will cancel; a deferred one gets the
/// handle the job's teardown calls, which sends `$/cancelRequest` for the id the
/// server is answering. The handler registers the backend before the request
/// starts, so a session end during the request finds it.
fn deferred(context: &CallContext) -> Deferred {
    let deferred = Deferred::new();
    if let Some(job) = context.job() {
        job.attach_backend(deferred.backend());
    }
    deferred
}

/// The position request one capability's arguments describe.
fn position_request(arguments: &Value) -> Result<PositionRequest<'_>, ErrorEnvelope> {
    let file = text(arguments, "file")?;
    let line = integer(arguments, "line")?;
    let character = integer(arguments, "character")?;
    let language = text(arguments, "language")?;
    let server = optional_text(arguments, "server")?.filter(|name| !name.is_empty());
    Ok(PositionRequest {
        file: Path::new(file),
        language,
        line,
        character,
        server,
    })
}

/// The document request one capability's arguments describe.
fn document_request(arguments: &Value) -> Result<DocumentRequest<'_>, ErrorEnvelope> {
    let file = text(arguments, "file")?;
    let language = text(arguments, "language")?;
    let server = optional_text(arguments, "server")?.filter(|name| !name.is_empty());
    Ok(DocumentRequest {
        file: Path::new(file),
        language,
        server,
    })
}

/// The cell's deadline, checked before a handler starts work.
fn unexpired(context: &CallContext) -> Result<(), ErrorEnvelope> {
    if context.expired() {
        return Err(ErrorEnvelope::new(
            ErrorCode::KernelTimeout,
            "the call did not finish within the cell's deadline".to_owned(),
            json!({"capability": NAMESPACE}),
            "",
        ));
    }
    Ok(())
}

/// One LSP refusal as the bridge's typed envelope.
///
/// The closed set has no `lsp.*` row - adding one belongs to `replen-errors` and
/// this item does not own that crate - so the code is the honest general one and
/// the LSP spelling travels in `details.lsp_code`, where a caller branches on it
/// without reading the sentence.
fn envelope(error: &LspError) -> ErrorEnvelope {
    let code = match error {
        LspError::TrustRefused { .. } => ErrorCode::TrustNotAccepted,
        _ => ErrorCode::ToolFailed,
    };
    ErrorEnvelope::new(
        code,
        error.to_string(),
        json!({"lsp_code": error.code(), "lsp": error.details()}),
        "",
    )
}

/// A required string argument.
fn text<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, ErrorEnvelope> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| argument(name, "it is required and must be a string"))
}

/// A required positive integer argument.
fn integer(arguments: &Value, name: &str) -> Result<u64, ErrorEnvelope> {
    let value = arguments
        .get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| argument(name, "it is required and must be a non-negative integer"))?;
    if value == 0 {
        return Err(argument(
            name,
            "positions are 1-based, so zero is not a position",
        ));
    }
    Ok(value)
}

/// An optional string argument; `null` and an absent key are both "not supplied".
fn optional_text<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| argument(name, "it must be a string when it is supplied")),
    }
}

/// A refused argument, naming the parameter.
fn argument(parameter: &str, reason: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        ErrorCode::ToolInvalidArgument,
        format!("`{parameter}` is refused: {reason}"),
        json!({"parameter": parameter, "reason": reason}),
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_namespace_declares_ten_capabilities() -> Result<(), Box<dyn std::error::Error>> {
        let schemas = schemas()?;
        let names: Vec<&str> = schemas.iter().map(|schema| schema.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "lsp.definition",
                "lsp.references",
                "lsp.implementation",
                "lsp.hover",
                "lsp.symbols",
                "lsp.diagnostics",
                "lsp.code_actions",
                "lsp.rename",
                "lsp.call_hierarchy",
                "lsp.server_status",
            ]
        );
        for schema in &schemas {
            assert_eq!(schema.namespace(), NAMESPACE);
            assert!(
                !schema.docstring.is_empty(),
                "{} has no docstring",
                schema.name
            );
            assert!(
                schema
                    .parameters
                    .iter()
                    .any(|parameter| parameter.name == "language"),
                "{} does not require a language",
                schema.name
            );
        }
        Ok(())
    }

    #[test]
    fn the_nine_requests_are_optional_and_status_is_never() -> Result<(), Box<dyn std::error::Error>>
    {
        // Deferral is a descriptor property of each schema: the nine requests
        // talk to a server and may outlive a cell; `server_status` starts
        // nothing and answers in milliseconds, so it stays in the cell.
        let schemas = schemas()?;
        let mut optional = 0;
        for schema in &schemas {
            if schema.name == "lsp.server_status" {
                assert_eq!(schema.deferral, Deferral::Never, "{}", schema.name);
                assert!(!schema.cancellable, "{}", schema.name);
            } else {
                assert_eq!(schema.deferral, Deferral::Optional, "{}", schema.name);
                assert!(schema.cancellable, "{}", schema.name);
                optional += 1;
            }
        }
        assert_eq!(optional, 9, "the nine request capabilities");
        Ok(())
    }

    #[test]
    fn a_zero_position_is_refused_by_name() {
        let error = integer(&json!({"line": 0}), "line")
            .err()
            .ok_or("expected a refusal");
        assert!(
            error
                .as_ref()
                .is_ok_and(|error| error.message.contains("1-based")),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn an_empty_server_is_not_a_name() -> Result<(), Box<dyn std::error::Error>> {
        let arguments = json!({
            "file": "src/lib.rs",
            "language": "rust",
            "server": "",
        });
        let request = document_request(&arguments)?;
        assert_eq!(request.server, None);
        Ok(())
    }
}
