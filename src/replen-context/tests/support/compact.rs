// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `compact` tests.

use replen_base::replen_provider::{Content, Message, Role, ToolDefinition};

/// The instructions a session runs under.
pub const SYSTEM: &str = "You are the implementer for P1.6.\n\
                          Read the brief, write the smallest change that satisfies it, \
                          and commit as soon as the tree is coherent.";

/// Where the work stands.
pub const PLAN: &str = "M1 / P1.6 / context compiler\n\
                        next: run the evidence";

/// The tool surface a request offers.
pub fn tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::new("repl", "Run Python against the native capability surface."),
        ToolDefinition::new("help", "Describe a capability namespace on demand."),
    ]
}

/// An assistant turn with plain text.
///
/// The fields are public, which is why this is a struct literal rather than a
/// constructor: `replen-provider` builds an assistant message from a completion,
/// and a test has no completion to build one from.
pub fn assistant(text: impl Into<String>) -> Message {
    Message {
        role: Role::Assistant,
        content: Content::Text(text.into()),
        tool_calls: Vec::new(),
        tool_call_id: None,
        name: None,
        reasoning: Vec::new(),
    }
}
