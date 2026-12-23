//! Shared wiring for the integration tests.
//!
//! Not a test crate of its own: `tests/support/mod.rs` is compiled into each
//! file that says `mod support;`, so a helper here is used by some of them and
//! not by others. The `dead_code` allow is for that, and it is the only
//! allowance in this crate's tests.
//!
//! Everything here is a builder over `Input` and nothing else: no clock, no
//! filesystem, no environment. A test that wanted host state would be testing
//! the host.

#![allow(dead_code)]

use automata_context::{DataBlock, Input, SkillEntry};
use automata_provider::{Content, Message, Role, ToolDefinition};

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

/// The installed skills, as the catalog carries them.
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
/// constructor: `automata-provider` builds an assistant message from a completion,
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

/// A tool result for the call the test pretends is pending.
pub fn tool_result(text: &str) -> Message {
    Message::tool_result("call_0001", Some("repl".to_owned()), text)
}

/// `count` retrieved blocks, each with a short body.
pub fn retrieval(count: usize) -> Vec<DataBlock> {
    (0..count)
        .map(|index| {
            DataBlock::new(
                format!("core:src/file{index}.rs#Symbol{index}"),
                format!("pub fn symbol_{index}() -> usize {{ {index} }}"),
            )
        })
        .collect()
}

/// `count` retrieved blocks whose bodies are large enough to fill a budget.
pub fn bulky_retrieval(count: usize) -> Vec<DataBlock> {
    (0..count)
        .map(|index| {
            DataBlock::new(
                format!("core:src/file{index}.rs#Symbol{index}"),
                format!(
                    "pub fn symbol_{index}(input: &str) -> Result<Vec<String>> {{ \
                     let mut out = Vec::new(); for line in input.lines() {{ \
                     out.push(line.to_owned()); }} Ok(out) }}"
                ),
            )
        })
        .collect()
}

/// The state of a session after `turn` exchanges.
///
/// The stable sections never change; the transcript grows by appending and the
/// retrieval changes every turn, which is what a real turn does.
pub fn session(turn: usize) -> Input {
    let mut history = Vec::new();
    for index in 0..turn {
        history.push(Message::user(format!("request {index}")));
        history.push(assistant(format!("answer {index}")));
    }
    Input::new()
        .with_system(SYSTEM)
        .with_tools(tools())
        .with_skills(skills())
        .with_plan(PLAN)
        .with_retrieval(vec![DataBlock::new(
            format!("core:src/turn{turn}.rs#Symbol"),
            format!("pub fn turn_{turn}() {{}}"),
        )])
        .with_history(history)
        .with_tool_results(vec![tool_result("ok")])
}
