//! The doubles a test needs, public so `tests/` can use them.
//!
//! `replen-provider` states the rule this module follows: a test helper that only
//! exists inside one crate's unit tests is a test helper that gets written
//! again, and the integration tests in `tests/` are another crate. `R2.4` will
//! need the same two doubles when it implements [`crate::replen_agent::Tools`] for real, and
//! the daemon's tests will need them when it wires the loop up.
//!
//! # What is here
//!
//! - [`NoWait`] records what the retry policy asked for and returns at once, so
//!   a backoff is asserted without a test waiting a real second.
//! - [`ScriptedTools`] answers calls from a script, records what it was asked,
//!   and records what it was told to abort. It is deliberately able to *fail* to
//!   clean up: [`Reply::Leak`] returns
//!   [`crate::replen_agent::ToolError::Cancelled`] without stopping anything, which is the
//!   only way to prove that the loop stops it anyway.
//!
//! Nothing here reads a clock, touches the network or depends on the host.

use std::cell::RefCell;

use crate::replen_provider::ToolDefinition;

use crate::replen_agent::cancel::Cancel;
use crate::replen_agent::clock::Millis;
use crate::replen_agent::retry::Waiter;
use crate::replen_agent::tools::{ToolError, ToolOutput, ToolRequest, Tools};

/// A waiter that records the delay and returns immediately.
#[derive(Debug, Default)]
pub struct NoWait {
    delays: RefCell<Vec<Millis>>,
}

impl NoWait {
    /// A waiter that has waited for nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every delay it was asked to wait for, in order.
    #[must_use]
    pub fn delays(&self) -> Vec<Millis> {
        self.delays.borrow().clone()
    }

    /// How many waits it was asked for.
    #[must_use]
    pub fn waits(&self) -> usize {
        self.delays.borrow().len()
    }

    /// How long it was asked to wait, in total.
    #[must_use]
    pub fn total(&self) -> Millis {
        self.delays
            .borrow()
            .iter()
            .fold(Millis::ZERO, |total, delay| total.saturating_add(*delay))
    }
}

impl Waiter for NoWait {
    fn wait(&self, delay: Millis, cancel: &Cancel) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        self.delays.borrow_mut().push(delay);
        true
    }
}

/// What one call of a [`ScriptedTools`] will do.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Answer with this text.
    Output(String),
    /// Refuse with this error.
    Error(ToolError),
    /// Report a cancellation without stopping anything.
    ///
    /// The tool "forgot" to clean up: the loop must call
    /// [`Tools::abort`] anyway.
    Leak,
}

impl Reply {
    /// An output with that text.
    pub fn text(content: impl Into<String>) -> Self {
        Self::Output(content.into())
    }
}

/// A tool dispatcher that answers from a script.
#[derive(Debug, Default)]
pub struct ScriptedTools {
    definitions: Vec<ToolDefinition>,
    script: RefCell<Vec<Reply>>,
    called: RefCell<Vec<String>>,
    aborted: RefCell<Vec<String>>,
}

impl ScriptedTools {
    /// A dispatcher that offers `definitions` and answers with `script`, in
    /// order. A call past the end of the script answers a fixed failure.
    #[must_use]
    pub const fn new(definitions: Vec<ToolDefinition>, script: Vec<Reply>) -> Self {
        Self {
            definitions,
            script: RefCell::new(script),
            called: RefCell::new(Vec::new()),
            aborted: RefCell::new(Vec::new()),
        }
    }

    /// A dispatcher that offers one tool, `name`, whose arguments are an empty
    /// object, and answers with `script`.
    #[must_use]
    pub fn single(name: &str, script: Vec<Reply>) -> Self {
        Self::new(vec![ToolDefinition::new(name, "a tool")], script)
    }

    /// The call ids it was asked to run, in order.
    #[must_use]
    pub fn called(&self) -> Vec<String> {
        self.called.borrow().clone()
    }

    /// The call ids it was told to abort, in order.
    #[must_use]
    pub fn aborted(&self) -> Vec<String> {
        self.aborted.borrow().clone()
    }
}

impl Tools for ScriptedTools {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        self.called.borrow_mut().push(request.call_id().to_owned());
        let reply = {
            let mut script = self.script.borrow_mut();
            if script.is_empty() {
                None
            } else {
                Some(script.remove(0))
            }
        };
        match reply {
            Some(Reply::Output(text)) => Ok(ToolOutput::text(text)),
            Some(Reply::Error(error)) => Err(error),
            Some(Reply::Leak) => Err(ToolError::Cancelled),
            None => Err(ToolError::Failed {
                // `tool.failed` rather than a code of its own: a fixture that
                // invented a spelling would be the stringly error the taxonomy
                // exists to make impossible.
                code: crate::replen_errors::ErrorCode::ToolFailed,
                message: String::from("the scripted dispatcher ran out of answers"),
            }),
        }
    }

    fn abort(&self, call_id: &str) -> bool {
        self.aborted.borrow_mut().push(call_id.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_provider::ToolCall;

    use super::{NoWait, Reply, ScriptedTools};
    use crate::replen_agent::cancel::Cancel;
    use crate::replen_agent::clock::Millis;
    use crate::replen_agent::retry::Waiter;
    use crate::replen_agent::tools::{ToolError, ToolRequest, Tools};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_no_wait_records_every_delay_and_returns_at_once() -> Fallible {
        let waiter = NoWait::new();
        let cancel = Cancel::new();
        assert!(waiter.wait(Millis::from_millis(100), &cancel));
        assert!(waiter.wait(Millis::from_millis(200), &cancel));
        assert_eq!(waiter.waits(), 2);
        assert_eq!(
            waiter.delays(),
            vec![Millis::from_millis(100), Millis::from_millis(200)]
        );
        assert_eq!(waiter.total(), Millis::from_millis(300));
        Ok(())
    }

    #[test]
    fn a_no_wait_refuses_to_wait_once_cancelled() -> Fallible {
        let waiter = NoWait::new();
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(!waiter.wait(Millis::from_millis(100), &cancel));
        assert_eq!(waiter.waits(), 0, "a cancelled wait must not be recorded");
        Ok(())
    }

    #[test]
    fn a_scripted_dispatcher_answers_in_order_and_records_the_calls() -> Fallible {
        let tools = ScriptedTools::single("repl", vec![Reply::text("one"), Reply::text("two")]);
        let cancel = Cancel::new();
        let first = ToolCall::new("call_1", "repl", "{}");
        let second = ToolCall::new("call_2", "repl", "{}");
        assert_eq!(tools.definitions().len(), 1);
        assert_eq!(
            tools
                .call(&ToolRequest::new(&first, &cancel, Millis::ZERO))?
                .content,
            "one"
        );
        assert_eq!(
            tools
                .call(&ToolRequest::new(&second, &cancel, Millis::ZERO))?
                .content,
            "two"
        );
        assert_eq!(tools.called(), vec!["call_1", "call_2"]);
        assert!(tools.abort("call_1"));
        assert_eq!(tools.aborted(), vec!["call_1"]);
        Ok(())
    }

    #[test]
    fn a_script_that_runs_out_is_a_typed_failure() -> Fallible {
        let tools = ScriptedTools::single("repl", Vec::new());
        let cancel = Cancel::new();
        let call = ToolCall::new("call_1", "repl", "{}");
        let error = tools
            .call(&ToolRequest::new(&call, &cancel, Millis::ZERO))
            .err();
        let Some(error) = error else {
            return Err("an empty script must fail".into());
        };
        assert_eq!(error.code(), crate::replen_errors::ErrorCode::ToolFailed);
        Ok(())
    }

    #[test]
    fn a_leaking_reply_reports_a_cancellation_and_stops_nothing() -> Fallible {
        let tools = ScriptedTools::single("repl", vec![Reply::Leak]);
        let cancel = Cancel::new();
        let call = ToolCall::new("call_1", "repl", "{}");
        let error = tools
            .call(&ToolRequest::new(&call, &cancel, Millis::ZERO))
            .err();
        assert_eq!(error, Some(ToolError::Cancelled));
        assert!(
            tools.aborted().is_empty(),
            "the tool itself must not have cleaned up, or the test proves nothing"
        );
        Ok(())
    }

    #[test]
    fn an_error_reply_is_returned_as_it_was_given() -> Fallible {
        let tools = ScriptedTools::single(
            "repl",
            vec![Reply::Error(ToolError::Refused {
                code: crate::replen_errors::ErrorCode::PermissionDenied,
                message: String::from("no"),
            })],
        );
        let cancel = Cancel::new();
        let call = ToolCall::new("call_1", "repl", "{}");
        let error = tools
            .call(&ToolRequest::new(&call, &cancel, Millis::ZERO))
            .err();
        let Some(error) = error else {
            return Err("a refusal must be returned".into());
        };
        assert_eq!(
            error.code(),
            crate::replen_errors::ErrorCode::PermissionDenied
        );
        Ok(())
    }
}
