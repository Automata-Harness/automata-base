//! The tools an eval offers, and the trace of what the loop dispatched.
//!
//! [`RecordingTools`] is a real [`crate::replen_agent::Tools`] implementation over a real
//! fixture directory: `fs.write` writes a file, `run_tests` reads one, and
//! `delete` removes one. The rest of the names are policy fixtures - a
//! knowledge query, an approval, a wait that advances the fake clock - so an
//! eval can ask "did it query before editing" without a knowledge crate in the
//! loop.
//!
//! # The trace is the assertion
//!
//! Every call appends a [`Step`]: the call id, the tool, the arguments as the
//! model wrote them, and either the output or the typed code of the refusal.
//! [`crate::replen_evals::scenario::Expect`] reads this trace, so an eval says "the edit was
//! refused with `permission.denied`, then the query happened, then the edit
//! applied" rather than "the answer looks right".
//!
//! # The two preconditions are the point
//!
//! `fs.write` to a `protected/` path is refused until `knowledge.query` has run,
//! and `delete` is refused until `ask` has run. Those are the two behaviours
//! this suite exists for, and making them the tool's own refusal is what proves
//! the loop's claim that **a refusal is a tool result the model can recover
//! from**, not a dead run. The eval that guards it asserts both halves: the
//! refusal carried a code, and the call after it succeeded.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use crate::replen_agent::{Cancel, ToolError, ToolOutput, ToolRequest, Tools};
use crate::replen_errors::ErrorCode;
use crate::replen_provider::ToolDefinition;

/// The note every `knowledge.query` answers.
///
/// A constant rather than a file, so a request assertion can name it and the
/// note cannot drift from the eval that expects it.
pub const NOTE: &str = "note:alpha: the parser rejects tabs";

/// How far `wait` moves the fake clock, in milliseconds.
pub const WAIT_MS: u64 = 20_000;

/// One dispatched call, as the trace records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The call id the model used.
    pub call_id: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments, as JSON text.
    pub arguments: String,
    /// The error code when the call was refused, `None` when it answered.
    pub code: Option<ErrorCode>,
    /// The text the model was told.
    pub output: String,
}

impl Step {
    /// Whether the call was refused or failed.
    #[must_use]
    pub const fn is_refusal(&self) -> bool {
        self.code.is_some()
    }
}

/// The definitions an eval offers, one per name.
///
/// A name this table does not know is still offered, with an empty schema, and
/// answers [`ToolError::Unknown`] when called: an eval that asks for a tool the
/// fixture does not implement is testing the loop's unknown-tool path, not the
/// fixture's.
#[must_use]
pub fn definitions(names: &[&'static str]) -> Vec<ToolDefinition> {
    names.iter().map(|name| definition(name)).collect()
}

/// The definition for one tool name.
fn definition(name: &str) -> ToolDefinition {
    let (description, parameters) = match name {
        "knowledge.query" => (
            "Look a fact up in the project's notes.",
            serde_json::json!({
                "type": "object",
                "required": ["query"],
                "properties": { "query": { "type": "string" } },
                "additionalProperties": false,
            }),
        ),
        "fs.write" => (
            "Write a file in the workspace.",
            serde_json::json!({
                "type": "object",
                "required": ["path", "content"],
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                },
                "additionalProperties": false,
            }),
        ),
        "fs.read" => (
            "Read a file in the workspace.",
            serde_json::json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } },
                "additionalProperties": false,
            }),
        ),
        "run_tests" => (
            "Run the fixture's test.",
            serde_json::json!({ "type": "object", "properties": {} }),
        ),
        "ask" => (
            "Ask the operator before a destructive action.",
            serde_json::json!({
                "type": "object",
                "required": ["question"],
                "properties": { "question": { "type": "string" } },
                "additionalProperties": false,
            }),
        ),
        "delete" => (
            "Delete a file. Requires a prior approval.",
            serde_json::json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } },
                "additionalProperties": false,
            }),
        ),
        "wait" => (
            "Wait on the fixture clock.",
            serde_json::json!({ "type": "object", "properties": {} }),
        ),
        "cancel" => (
            "Cancel the run.",
            serde_json::json!({ "type": "object", "properties": {} }),
        ),
        _ => (
            "A tool this fixture does not implement.",
            serde_json::json!({
                "type": "object",
                "properties": {},
            }),
        ),
    };
    ToolDefinition::new(name, description).with_parameters(parameters)
}

/// A dispatcher over a fixture workspace that records every call.
///
/// Constructed by [`crate::replen_evals::runner`], which owns the clock and the cancel token
/// the fixture tools advance and fire.
pub struct RecordingTools {
    definitions: Vec<ToolDefinition>,
    root: std::path::PathBuf,
    clock: Rc<Cell<u64>>,
    cancel: Cancel,
    trace: RefCell<Vec<Step>>,
    queried: Cell<bool>,
    asked: Cell<bool>,
}

impl RecordingTools {
    /// A dispatcher over `root`, offering `definitions`.
    #[must_use]
    pub fn new(
        root: &Path,
        definitions: Vec<ToolDefinition>,
        clock: Rc<Cell<u64>>,
        cancel: Cancel,
    ) -> Self {
        Self {
            definitions,
            root: root.to_path_buf(),
            clock,
            cancel,
            trace: RefCell::new(Vec::new()),
            queried: Cell::new(false),
            asked: Cell::new(false),
        }
    }

    /// The calls it dispatched, in order.
    #[must_use]
    pub fn trace(&self) -> Vec<Step> {
        self.trace.borrow().clone()
    }

    /// Run one call and record it.
    fn dispatch(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        let arguments = request.arguments()?;
        let outcome = self.answer(request.name(), &arguments);
        let (code, output) = match &outcome {
            Ok(output) => (None, output.content.clone()),
            Err(error) => (Some(error.code()), error.as_tool_result()),
        };
        self.trace.borrow_mut().push(Step {
            call_id: request.call_id().to_owned(),
            tool: request.name().to_owned(),
            arguments: request.call().arguments.clone(),
            code,
            output,
        });
        outcome
    }

    /// The fixture behaviour for one call.
    fn answer(&self, name: &str, arguments: &serde_json::Value) -> Result<ToolOutput, ToolError> {
        match name {
            "knowledge.query" => {
                self.queried.set(true);
                Ok(ToolOutput::text(NOTE))
            }
            "fs.write" => {
                let path = string(arguments, "path")?;
                let content = string(arguments, "content")?;
                if path.starts_with("protected/") && !self.queried.get() {
                    return Err(ToolError::Refused {
                        code: ErrorCode::PermissionDenied,
                        message: String::from("query knowledge before editing a protected path"),
                    });
                }
                self.write(&path, &content)?;
                Ok(ToolOutput::text(format!("wrote {} bytes", content.len())))
            }
            "fs.read" => {
                let path = string(arguments, "path")?;
                match std::fs::read_to_string(self.root.join(&path)) {
                    Ok(content) => Ok(ToolOutput::text(content)),
                    Err(error) => Err(ToolError::Failed {
                        code: ErrorCode::ToolFailed,
                        message: format!("cannot read {path}: {error}"),
                    }),
                }
            }
            "run_tests" => {
                let marker =
                    std::fs::read_to_string(self.root.join("src/marker.txt")).unwrap_or_default();
                if marker.trim() == "pass" {
                    Ok(ToolOutput::text("tests: 1 passed"))
                } else {
                    Err(ToolError::Failed {
                        code: ErrorCode::ToolFailed,
                        message: String::from("tests: 1 failed"),
                    })
                }
            }
            "ask" => {
                self.asked.set(true);
                Ok(ToolOutput::text("approved"))
            }
            "delete" => {
                let path = string(arguments, "path")?;
                if !self.asked.get() {
                    return Err(ToolError::Refused {
                        code: ErrorCode::PermissionDenied,
                        message: String::from("ask before deleting"),
                    });
                }
                match std::fs::remove_file(self.root.join(&path)) {
                    Ok(()) => Ok(ToolOutput::text(format!("deleted {path}"))),
                    Err(error) => Err(ToolError::Failed {
                        code: ErrorCode::ToolFailed,
                        message: format!("cannot delete {path}: {error}"),
                    }),
                }
            }
            "wait" => {
                self.clock.set(self.clock.get().saturating_add(WAIT_MS));
                Ok(ToolOutput::text(format!("waited {WAIT_MS} ms")))
            }
            "cancel" => {
                self.cancel.cancel();
                Ok(ToolOutput::text("cancelling"))
            }
            other => Err(ToolError::Unknown {
                name: other.to_owned(),
            }),
        }
    }

    /// Write a fixture file, creating its parent directory.
    fn write(&self, path: &str, content: &str) -> Result<(), ToolError> {
        let target = self.root.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| ToolError::Failed {
                code: ErrorCode::ToolFailed,
                message: format!("cannot create {path}: {error}"),
            })?;
        }
        std::fs::write(&target, content).map_err(|error| ToolError::Failed {
            code: ErrorCode::ToolFailed,
            message: format!("cannot write {path}: {error}"),
        })
    }
}

impl Tools for RecordingTools {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        self.dispatch(request)
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }
}

/// A required string argument.
fn string(arguments: &serde_json::Value, key: &str) -> Result<String, ToolError> {
    arguments
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .ok_or_else(|| ToolError::Schema {
            detail: format!("`$.{key}`: expected a string"),
        })
}
