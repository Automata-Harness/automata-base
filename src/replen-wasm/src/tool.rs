//! The harness side of `call-tool`: the host calls the tool, never the guest.
//!
//! A component cannot reach a native tool by itself. The host function
//! `call-tool` checks the grant, then hands the call to a [`ToolHost`]. The
//! trait is the seam between this crate and `replen-tools`; this item supplies a
//! static implementation for tests and leaves the real dispatch to the caller
//! that owns the tool registry.

use std::collections::BTreeMap;

use crate::replen_wasm::run::ToolFailure;

/// A tool the host can call on an addon's behalf.
pub trait ToolHost {
    /// Call `tool` with `arguments`, or return the typed failure the guest
    /// will see.
    ///
    /// # Errors
    ///
    /// Returns [`ToolFailure`] when the tool does not exist, refuses, or fails.
    fn call(&mut self, tool: &str, arguments: &str) -> Result<String, ToolFailure>;
}

/// A tool table with fixed answers, for tests and for a caller that has no
/// tool registry yet.
#[derive(Clone, Debug, Default)]
pub struct StaticTools {
    answers: BTreeMap<String, String>,
}

impl StaticTools {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same table with `tool` answering `answer`.
    #[must_use]
    pub fn with(mut self, tool: impl Into<String>, answer: impl Into<String>) -> Self {
        self.answers.insert(tool.into(), answer.into());
        self
    }

    /// Add one answer.
    pub fn insert(&mut self, tool: impl Into<String>, answer: impl Into<String>) {
        self.answers.insert(tool.into(), answer.into());
    }
}

impl ToolHost for StaticTools {
    fn call(&mut self, tool: &str, arguments: &str) -> Result<String, ToolFailure> {
        let _ = arguments;
        self.answers.get(tool).cloned().ok_or_else(|| ToolFailure {
            code: String::from("tool.unknown"),
            message: format!("no tool named `{tool}`"),
        })
    }
}
