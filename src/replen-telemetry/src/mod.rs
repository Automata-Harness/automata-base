//! Tokens, cache, cost and interventions.
//!
//! This crate is a **projection**, not a store. Every number it produces is
//! already in the event log, and the fold that reads it reads nothing else: no
//! clock, no socket, no filesystem, no model. A projection over a recorded log
//! therefore answers the same way a year later, and a session with no events
//! projects to zeroes rather than to an error.
//!
//! # What it measures
//!
//! One command at a time, and **four kinds counted apart** because their costs
//! are not comparable: a cell statement (one `repl` call, the unit the model
//! issues), a skill invocation (a separate clean room with its own interpreter,
//! `S5.5b`), a tool call, and an MCP call. A single "command" total across the
//! four is meaningless and this crate does not produce one.
//!
//! | Field | Event it comes from |
//! |---|---|
//! | `calls` | [`crate::replen_events::kinds::TOOL_CALL_STARTED`] |
//! | `finished` | [`crate::replen_events::kinds::TOOL_CALL_FINISHED`] |
//! | `elapsed` | the `ts` delta between a started row and its finished row |
//! | `failures[].code` | [`crate::replen_events::kinds::ERROR_RECORDED`] |
//!
//! A command's kind is read from the `tool` field of its `tool_call` rows:
//! `repl` is a cell statement, `skill.call` is a skill invocation, `mcp.call`
//! is an MCP call, and any other name is a plain tool call. The set of kinds is
//! closed; an unrecognised name is a tool call, never a fifth kind.
//!
//! **Only `repl` has a producer today.** Both dispatchers refuse every other
//! tool name before writing, so every `tool_call` row this tree emits is a cell
//! statement; a skill invocation is a capability a cell calls, and is therefore
//! one cell statement, and `ai.mcp.call` records an audit line rather than an
//! event. The `skill.call` and `mcp.call` arms are reserved for producers not
//! yet written. The `projection` module carries the detail and the note on
//! which writer emits which cause.
//!
//! # Zero and unknown are different answers
//!
//! `calls` is a count, so a command kind the log never mentions is `0`. Elapsed
//! time is a measurement, so it is [`Elapsed::Known`] only when every call of
//! that kind was paired with its finish; a started row with no finish is
//! [`Elapsed::Unknown`], not `0`. A missing fact is never rendered as a zero.
//!
//! # What a session cost
//!
//! [`cost::CostReport`] is the money half of the same fold: tokens and latency
//! per model from the `model_call` rows, weighted tokens per run from the
//! `budget.settled` rows, and no clock anywhere. [`cost::NOT_RECORDED`] is the
//! list of facts the log does not carry - the cached share, the reasoning
//! split, a currency, the work item, a retry count and a review count - and a
//! report prints it beside the numbers rather than leaving a reader to assume a
//! zero.
//!
//! What the log *does* carry, beside the money, is what a run took from a
//! person: a `permission.answered` row names the run and whether the answer was
//! `allowed`, so [`cost::RunSpend::interventions`] and its `denied` share are
//! counts, and an `error.recorded` row names the run it interrupted, so
//! [`cost::RunSpend::failures`] is one too.
//!
//! [`export`] renders that report as the versioned document `replen cost --json`
//! prints, in the canonical [`crate::replen_events::Json`] the event crate already owns.
//! It is the crate's wire shape, written by hand, which is why `serde` is not a
//! dependency here.
//!
//! # What a session's context produced and delivered
//!
//! [`context::ContextReport`] is the byte and cache half of the same session
//! measurement: the cells' produced, delivered and saved bytes, and the
//! provider's prompt-cache reads and writes per session. It folds facts the
//! session already holds - the kernel's artifact tails and the ledger's usage -
//! so it is not a second log. [`context`]'s module documentation says which
//! producer is not wired yet and why a missing tail is unknown rather than zero.
//!
//! # What a session thought of itself
//!
//! [`verdict::JudgmentReport`] folds the three judgments a session records about
//! its own work: the outcome **verdict**, which carries the model's claim and the
//! harness's check of it, a demoted 1-10 **score** with its reason, and a
//! session-end pairwise **preference** between two approaches the session took.
//! The score is kept only if it predicts - [`verdict::Prediction`] is that test,
//! and a score that does not predict is noise to be removed.
//!
//! # MCP use, and whether the answer was used downstream
//!
//! [`mcp::McpUseReport`] is the MCP half: per server, the calls, the tools, the
//! bytes returned and the elapsed time, and - the substitute for a self-rating
//! nobody can observe - whether an identifier the server returned
//! appeared in the session's later text, and whether the same server was asked
//! a near-identical question again. Calls, used downstream, re-queried and
//! failed are four separate counts, and [`mcp`]'s module documentation says
//! what the log does not carry.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::RunId;
//! use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
//! use replen_base::replen_telemetry::{CommandKind, Elapsed, SessionTelemetry};
//!
//! let run = RunId::parse("run_0000000000000000000000000a")?;
//! let repl = || Actor::Tool {
//!     tool: String::from("repl"),
//! };
//! let started = EventDraft::new(
//!     Timestamp::from_millis(1_000),
//!     repl(),
//!     Payload::ToolCallStarted {
//!         run,
//!         tool: String::from("repl"),
//!         arguments: String::from("{\"code\":\"1 + 1\"}"),
//!     },
//! )
//! .at(replen_base::replen_events::Seq::FIRST);
//! let finished = EventDraft::new(
//!     Timestamp::from_millis(1_250),
//!     repl(),
//!     Payload::ToolCallFinished {
//!         run,
//!         tool: String::from("repl"),
//!         ok: true,
//!         summary: String::from("2"),
//!     },
//! )
//! .at(replen_base::replen_events::Seq::new(2)?);
//!
//! let telemetry = SessionTelemetry::project(&[started, finished]);
//! let cell = telemetry.command(CommandKind::CellStatement);
//! assert_eq!(cell.calls, 1);
//! assert_eq!(cell.elapsed, Elapsed::Known(250));
//! assert_eq!(telemetry.command(CommandKind::McpCall).calls, 0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod context;
pub mod cost;
pub mod export;
pub mod mcp;
mod projection;
pub mod verdict;

pub use context::{CacheReport, CacheUsage, CellOutput, ContextReport, OutputReport};
pub use cost::{CostReport, ModelSpend, NOT_RECORDED, RunSpend};
pub use mcp::{Identifier, IdentifierKind, McpUseReport, ServerUse, ToolUse};
pub use projection::{CommandKind, CommandStats, Elapsed, Failure, SessionTelemetry};
pub use verdict::{JudgmentReport, Prediction, Preference, Score, Verdict};
