//! The seam the tool dispatcher plugs into.
//!
//! `replen-tools` is not a dependency of this crate and must not become one: the
//! turn loop is the thing that decides *when* a call is dispatched, *whether*
//! its arguments match the schema the model was offered, and *what the model is
//! told* when it does not. Running the call is somebody else's job. That
//! somebody is `R2.4`, and [`Tools`] is the only thing it has to implement.
//!
//! # What the loop guarantees to a tool
//!
//! - **Validated arguments.** [`ToolRequest::arguments`] answers a parsed
//!   [`serde_json::Value`] whose shape the loop has already checked against the
//!   tool's declared schema. A tool does not parse JSON and does not re-check
//!   types.
//! - **A cancel token.** [`ToolRequest::cancel`] is the same token the loop
//!   watches. A tool that spawns a process, opens a socket or starts a kernel
//!   polls it and stops when it fires. `P1.5`'s review checklist says
//!   cancellation leaves no running process, and the only place a process can
//!   be left running is inside a tool.
//! - **A deadline.** [`ToolRequest::deadline`] is the wall-clock instant the
//!   run must be finished by, computed on the injected clock. A tool that can
//!   bound itself does so against this rather than against a fresh
//!   `SystemTime::now`.
//!
//! # What the loop guarantees about a tool
//!
//! - **An error is not a failure.** [`ToolError`] becomes a tool result the
//!   model reads, with a stable `code` in it. The loop never panics on a tool
//!   error and never aborts the run for one: a model told "the path is outside
//!   the workspace" can choose another path, and a run that died there would
//!   have spent the turn for nothing.
//! - **Nothing is left running.** [`Tools::abort`] is called for the call in
//!   flight when a cancel is observed, whether or not the tool cleaned up
//!   itself. That is belt and braces on purpose: the loop cannot see inside a
//!   tool, so it does not take the tool's word for it.
//! - **A tool that was not called is not blamed.** No call means no result
//!   message, which is what the transcript requires: a tool message with no
//!   call before it is a protocol error.

use crate::replen_errors::ErrorCode;
use crate::replen_provider::{ToolCall, ToolDefinition};
use serde_json::Value;

use crate::replen_agent::cancel::Cancel;
use crate::replen_agent::clock::Millis;

/// One call, as a tool receives it.
#[derive(Debug)]
pub struct ToolRequest<'a> {
    call: &'a ToolCall,
    cancel: &'a Cancel,
    deadline: Millis,
}

impl<'a> ToolRequest<'a> {
    /// A call, with the token and the deadline the run is under.
    #[must_use]
    pub const fn new(call: &'a ToolCall, cancel: &'a Cancel, deadline: Millis) -> Self {
        Self {
            call,
            cancel,
            deadline,
        }
    }

    /// The call the model made: its id, its name and its raw arguments.
    #[must_use]
    pub const fn call(&self) -> &'a ToolCall {
        self.call
    }

    /// The tool's name.
    #[must_use]
    pub fn name(&self) -> &'a str {
        &self.call.name
    }

    /// The call's id, which is the handle the answer is keyed by.
    #[must_use]
    pub fn call_id(&self) -> &'a str {
        &self.call.id
    }

    /// The arguments, parsed.
    ///
    /// # Errors
    ///
    /// [`ToolError::Schema`] when the arguments are not a JSON value. The
    /// provider validates that they are JSON before a call is ever assembled,
    /// so this is a defence rather than a path: a call that reached here with
    /// unparseable arguments came from a hand-built [`ToolCall`], and it is
    /// still refused rather than unwrapped.
    pub fn arguments(&self) -> Result<Value, ToolError> {
        serde_json::from_str(&self.call.arguments).map_err(|error| ToolError::Schema {
            detail: format!("the arguments are not JSON: {error}"),
        })
    }

    /// The token the tool must watch.
    #[must_use]
    pub const fn cancel(&self) -> &'a Cancel {
        self.cancel
    }

    /// The instant the run must be finished by.
    #[must_use]
    pub const fn deadline(&self) -> Millis {
        self.deadline
    }
}

/// What a tool answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    /// The text the model reads. A digest, an excerpt, a count: `SPEC.md`
    /// section 6 asks for the bytes to go to disk and the model to read the
    /// slice it needs, and that choice is the tool's.
    pub content: String,
}

impl ToolOutput {
    /// An output with that text.
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

/// Why a call did not produce an output.
///
/// Every variant carries what the model needs to try again, and a stable
/// [`ToolError::code`] so a report, a log line and a test agree on what
/// happened without matching on prose. The code is
/// [`crate::replen_errors::ErrorCode`] and not a string: a tool result cannot carry a
/// spelling outside `docs/errors.md`, which is the review checklist's "no
/// stringly error reaches the model" held by the type rather than by a review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolError {
    /// No tool of that name is registered.
    Unknown {
        /// The name the model asked for.
        name: String,
    },
    /// The arguments did not match the schema the model was offered.
    Schema {
        /// What was wrong, with the path of the offending value.
        detail: String,
    },
    /// The tool ran and said no: a permission, a policy, a precondition.
    Refused {
        /// The code, from the closed set, such as `permission.denied`.
        code: ErrorCode,
        /// What the model should do instead.
        message: String,
    },
    /// The tool ran and broke.
    Failed {
        /// The code, from the closed set.
        code: ErrorCode,
        /// What went wrong, bounded by the tool.
        message: String,
    },
    /// The tool stopped because the run was cancelled.
    Cancelled,
}

impl ToolError {
    /// The code a caller branches on, from the closed set.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::Unknown { .. } => ErrorCode::ToolUnknown,
            Self::Schema { .. } => ErrorCode::ToolInvalidArgument,
            Self::Refused { code, .. } | Self::Failed { code, .. } => *code,
            Self::Cancelled => ErrorCode::ToolCancelled,
        }
    }

    /// What the model is told, when the error is not a refusal with its own
    /// message.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Unknown { name } => {
                format!("no tool named `{name}` is registered; call one that is")
            }
            Self::Schema { detail } => format!("the arguments were refused: {detail}"),
            Self::Refused { message, .. } | Self::Failed { message, .. } => message.clone(),
            Self::Cancelled => String::from("the call was cancelled before it finished"),
        }
    }

    /// The tool result text: a typed error the model can read and act on.
    ///
    /// JSON rather than prose, because the model is being given data and a
    /// `code` it can match on, and because a test can assert the code without
    /// asserting a sentence.
    #[must_use]
    pub fn as_tool_result(&self) -> String {
        self.as_tool_result_with(None)
    }

    /// The tool result text with the refused tool's documentation attached.
    ///
    /// A usage error is the model's chance to repair the call, so the result
    /// carries the same description and parameter schema the tool was offered
    /// with. The documentation is optional because a runtime refusal has its own
    /// message and no argument shape to restate.
    #[must_use]
    pub fn as_tool_result_with(&self, documentation: Option<&str>) -> String {
        let mut error = serde_json::json!({
            "code": self.code().as_str(),
            "message": self.message(),
            "retryable": self.code().retryable(),
        });
        if let Some(documentation) = documentation.filter(|text| !text.is_empty()) {
            error["documentation"] = serde_json::Value::String(documentation.to_owned());
        }
        serde_json::json!({ "error": error }).to_string()
    }
}

impl core::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ToolError {}

/// Where a call is dispatched to.
///
/// Three methods, and all are required. `R2.4` implements this over `replen-tools`;
/// this crate's tests implement it over a script.
pub trait Tools {
    /// The tools the model may call, with the schemas it is offered.
    ///
    /// The loop offers the model exactly this list and validates a call against
    /// exactly this list, so the schema the model was shown and the schema the
    /// dispatcher accepts cannot drift apart. It is also why the loop does not
    /// take a second list of definitions: two lists is one list that is wrong.
    fn definitions(&self) -> &[ToolDefinition];

    /// Run one call.
    ///
    /// # Errors
    ///
    /// [`ToolError`] for anything that stops the call. The loop turns it into a
    /// tool result; it is never a reason to abandon the run.
    fn call(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError>;

    /// Stop whatever `call_id` started, and do not return until it has stopped.
    ///
    /// Answers whether there was anything to stop. Called by the loop when a
    /// cancel is observed and when a tool reported [`ToolError::Cancelled`], so
    /// a tool that forgot to clean up is still cleaned up.
    fn abort(&self, call_id: &str) -> bool;

    /// The operator turns this round produced, drained.
    ///
    /// An ask is answered by a client, and the answer is instruction from the
    /// operator: the loop appends each string here as a `Message::user` at the
    /// next turn boundary rather than leaving it in a tool result. The default
    /// is empty, so a host that never asks pays nothing. A tool host that does
    /// ask returns the answers once: the loop drains them, and a second turn
    /// must not see an answer already delivered.
    fn operator_turns(&self) -> Vec<String> {
        Vec::new()
    }

    /// Prompts queued for delivery at the next safe model boundary in this
    /// run, drained. The loop appends each as a user message after the current
    /// tool batch and before the next model call. The default is empty.
    fn next_round_turns(&self) -> Vec<String> {
        Vec::new()
    }

    /// Block while the harness is paused, returning early if the run is
    /// cancelled. The loop calls this before each model call and each tool
    /// call, so a pause stops new work without throwing away the run. The
    /// default is no pause.
    fn wait_while_paused(&self) {}

    /// Whether the model explicitly asked the harness to stop this run (for
    /// example through `ai.operator.stop`). The default is false.
    fn stop_requested(&self) -> bool {
        false
    }
}

/// A dispatcher with no tools registered.
///
/// The default a run starts with, so that a run that was never given tools
/// offers none to the model, and refuses a call anyway with a typed result
/// rather than a panic. It is the honest answer for a turn that offered no
/// tools: a model that called one is talking to a harness that has nothing to
/// run.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTools;

impl Tools for NoTools {
    fn definitions(&self) -> &[ToolDefinition] {
        &[]
    }

    fn call(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        Err(ToolError::Unknown {
            name: request.name().to_owned(),
        })
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_errors::ErrorCode;
    use crate::replen_provider::ToolCall;

    use super::{NoTools, ToolError, ToolOutput, ToolRequest, Tools};
    use crate::replen_agent::cancel::Cancel;
    use crate::replen_agent::clock::Millis;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_request_exposes_the_call_and_parses_its_arguments() -> Fallible {
        let call = ToolCall::new("call_1", "repl", r#"{"code":"1+1"}"#);
        let cancel = Cancel::new();
        let request = ToolRequest::new(&call, &cancel, Millis::from_millis(5_000));
        assert_eq!(request.name(), "repl");
        assert_eq!(request.call_id(), "call_1");
        assert_eq!(request.deadline(), Millis::from_millis(5_000));
        assert!(!request.cancel().is_cancelled());
        let arguments = request.arguments()?;
        assert_eq!(arguments.get("code").and_then(|v| v.as_str()), Some("1+1"));
        Ok(())
    }

    #[test]
    fn arguments_that_are_not_json_are_a_schema_error() -> Fallible {
        let call = ToolCall::new("call_1", "repl", "{not json");
        let cancel = Cancel::new();
        let request = ToolRequest::new(&call, &cancel, Millis::ZERO);
        let error = request.arguments().err();
        let Some(error) = error else {
            return Err("unparseable arguments must be refused".into());
        };
        assert_eq!(error.code(), ErrorCode::ToolInvalidArgument);
        Ok(())
    }

    #[test]
    fn every_error_carries_a_code_and_a_message() -> Fallible {
        let errors = [
            ToolError::Unknown {
                name: String::from("repl"),
            },
            ToolError::Schema {
                detail: String::from("`$.path`: expected string"),
            },
            ToolError::Refused {
                code: ErrorCode::PermissionDenied,
                message: String::from("outside the workspace"),
            },
            ToolError::Failed {
                code: ErrorCode::KernelTimeout,
                message: String::from("it did not answer"),
            },
            ToolError::Cancelled,
        ];
        for error in errors {
            assert!(ErrorCode::parse(error.code().as_str()).is_some());
            assert_ne!(error.message(), "");
        }
        Ok(())
    }

    #[test]
    fn a_tool_error_becomes_a_typed_result_the_model_can_read() -> Fallible {
        let error = ToolError::Unknown {
            name: String::from("write_file"),
        };
        let text = error.as_tool_result();
        let parsed: serde_json::Value = serde_json::from_str(&text)?;
        assert_eq!(
            parsed
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(|code| code.as_str()),
            Some("tool.unknown")
        );
        assert_eq!(error.code(), ErrorCode::ToolUnknown);
        assert_eq!(
            parsed
                .get("error")
                .and_then(|error| error.get("retryable"))
                .and_then(serde_json::Value::as_bool),
            Some(false),
            "a terminal refusal says retry cannot help"
        );
        Ok(())
    }

    #[test]
    fn a_tool_result_carries_a_code_from_the_closed_set() -> Fallible {
        // The review checklist's "no stringly error reaches the model", asserted
        // where the model reads it: the JSON a tool result is built from names a
        // code `ErrorCode::parse` knows, for every variant. The variant field is
        // the enum, so a hand-written spelling cannot reach this; what this holds
        // is that the serialised form is the spelling the catalogue answers to.
        let errors = [
            ToolError::Unknown {
                name: String::from("repl"),
            },
            ToolError::Schema {
                detail: String::from("`$.path`: expected string"),
            },
            ToolError::Refused {
                code: ErrorCode::PermissionDenied,
                message: String::from("outside the workspace"),
            },
            ToolError::Failed {
                code: ErrorCode::KernelFailed,
                message: String::from("the kernel answered with an error"),
            },
            ToolError::Cancelled,
        ];
        for error in errors {
            let text = error.as_tool_result();
            let parsed: serde_json::Value = serde_json::from_str(&text)?;
            let code = parsed
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(|code| code.as_str())
                .ok_or_else(|| format!("no code in {text}"))?;
            assert_eq!(ErrorCode::parse(code), Some(error.code()), "{text}");
        }
        Ok(())
    }

    #[test]
    fn no_tools_refuses_every_call_with_a_typed_result() -> Fallible {
        let call = ToolCall::new("call_1", "repl", "{}");
        let cancel = Cancel::new();
        let request = ToolRequest::new(&call, &cancel, Millis::ZERO);
        let error = NoTools.call(&request).err();
        let Some(error) = error else {
            return Err("a call with no dispatcher must be refused".into());
        };
        assert_eq!(error.code(), ErrorCode::ToolUnknown);
        assert!(!NoTools.abort("call_1"), "there is nothing to stop");
        assert_eq!(ToolOutput::text("x").content, "x");
        Ok(())
    }
}
