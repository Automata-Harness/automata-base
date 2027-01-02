// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `volatile` tests.

use replen_base::replen_context::SkillEntry;
use replen_base::replen_provider::{Content, Message, Role};

/// The instructions a session runs under.
pub const SYSTEM: &str = "You are the implementer for P1.6.\n\
                          Read the brief, write the smallest change that satisfies it, \
                          and commit as soon as the tree is coherent.";

/// Where the work stands.
pub const PLAN: &str = "M1 / P1.6 / context compiler\n\
                        next: run the evidence";

/// The installed skills, as the catalog carries them.
#[must_use]
pub fn skills() -> Vec<SkillEntry> {
    vec![
        SkillEntry::new(
            "context-engineering",
            "context",
            "Sectioning, clearing and compaction.",
        ),
        SkillEntry::new(
            "prompt-caching",
            "prompts",
            "Prefix stability and cache markers.",
        ),
    ]
}

/// An assistant turn with plain text.
///
/// The fields are public, which is why this is a struct literal rather than a
/// constructor: `replen-provider` builds an assistant message from a completion,
/// and a test has no completion to build one from.
#[must_use]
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

/// A tool result for the call the test pretends is pending.
#[must_use]
pub fn tool_result(text: &str) -> Message {
    Message::tool_result("call_0001", Some("repl".to_owned()), text)
}
