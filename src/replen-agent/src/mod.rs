//! The turn loop: stream, tools, cancel, retry.
//!
//! One run is a sequence of model calls, and this crate is the thing that makes
//! one happen. It compiles the request with [`crate::replen_context`], streams the turn
//! through [`crate::replen_provider`], dispatches the tool calls the model asked for,
//! settles the budget at what the provider measured, and stops on a bound with a
//! typed reason. Nothing here talks to a network, reads a clock, or starts a
//! process: every one of those is a seam with a double in [`testing`].
//!
//! # The pieces, and what each is a seam for
//!
//! | piece | trait | who implements it |
//! |---|---|---|
//! | the model | [`crate::replen_provider::Provider`] | `replen-provider`'s adapters, over a [`crate::replen_provider::Transport`] |
//! | the money | [`crate::replen_budget::Ledger`] | `replen-budget`, already merged |
//! | the context | [`crate::replen_context::Compiler`] | `replen-context`, already merged |
//! | the tools | [`Tools`] | **`R2.4`, over `replen-tools`** |
//! | the time | [`Clock`] | [`SystemClock`] in the daemon, [`FakeClock`] in a test |
//! | the waiting | [`Waiter`] | [`SystemWait`](retry::SystemWait) in the daemon, [`testing::NoWait`] in a test |
//! | the cancel | [`Cancel`] | whoever can cancel: a signal, a keypress, a test |
//! | the showing | [`Sink`] | the daemon's `turn.delta` publisher; [`NoSink`] when nobody watches |
//!
//! [`Tools`] is the one seam this item defines and does not fill. `replen-tools`,
//! `replen-kernel` and `replen-store` are not dependencies of this crate and must not
//! become ones: the loop decides *when* a call is dispatched, *whether* its
//! arguments match the schema the model was offered, and *what the model is told*
//! when it does not, and running the call is a different crate's problem. A
//! `Tools` implementation answers three questions - which tools are offered, run
//! this one, stop that one - and that is the whole contract.
//!
//! # The four properties
//!
//! The item's review checklist, and where each is kept:
//!
//! 1. **Cancel stops within one frame.** The loop checks the token before it
//!    pulls each frame, then drops the stream, which closes the transport's body.
//!    `tests/cancel.rs` proves the loop returns, the transport was told, and the
//!    frames after the cancel were never read.
//! 2. **Retries respect budget.** Every attempt reserves before it reaches the
//!    provider and settles at what arrived, so a retry is a spend and a pool
//!    with nothing left refuses the attempt instead of paying for it.
//!    `tests/retry.rs` exhausts the pool and asserts the refusal names the
//!    budget.
//! 3. **No unbounded loop.** The run is a `for` bounded by
//!    [`Limits::turns`](limits::Limits::turns), the retry is a `for` bounded by
//!    [`RetryPolicy::attempts`](retry::RetryPolicy::attempts), and the one
//!    `loop` is the frame pump, whose three exits are all typed.
//! 4. **Cancellation leaves no running process.** The token reaches every tool
//!    call, and the loop calls [`Tools::abort`] for the call in flight whether or
//!    not the tool cleaned up. `tests/cancel.rs` proves it with a tool that
//!    deliberately leaks a process.
//!
//! # What a turn costs
//!
//! `SPEC.md` section 6: "A credit is one ordinary agent turn", and the ledger's
//! arithmetic is in weighted tokens. So each model call reserves
//! [`ONE_TURN`] weighted tokens by default - one credit - and settles at the
//! usage the provider reported. A run of eight turns is eight turns of budget,
//! and a retry is another: the provider bills for it, so the pool must have
//! promised it.
//!
//! A refusal from the pool is not an error. [`StopReason::Budget`] is how a run
//! ends when the pool says "not at this size", because nothing was spent on the
//! attempt that did not happen and raising the pool is a human decision
//! (`SPEC.md` section 4, rung 5).
//!
//! # Determinism
//!
//! `SPEC.md` section 4 makes replay a correctness property. This crate reads no
//! clock, draws no random number and opens no socket: time arrives through
//! [`Clock`], the retry jitter is a pure function of a seed and an attempt
//! number, and the network is [`crate::replen_provider::Transport`]'s. A run over the same
//! conversation, the same recorded provider and the same seed produces the same
//! record, twice.
//!
//! # What is not here
//!
//! The context compiler is `replen-context`'s, and this crate is its first caller:
//! [`Context`] is the material a run compiles from, [`Agent::run`] compiles each
//! turn from it, and a conversation that outgrows its budget is compacted once
//! rather than sent whole. The event log is `replen-store`'s: [`Run`] carries the
//! facts, [`run::TurnRecord::settlement`] is `replen-budget`'s `Settlement` field
//! for field, and [`run::CompactionRecord::boundary`] is `replen-context`'s
//! `Boundary` field for field, so appending either is a copy rather than a
//! translation. The decision ladder is `replen-decide`'s, and a turn is not a
//! decision: the model proposes tool calls, the loop validates them against a
//! schema, and nothing here mutates state.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_agent::{Agent, FakeClock};
//! use replen_base::replen_budget::{Attribution, Ledger, PoolConfig};
//! use replen_base::replen_core::SessionId;
//! use replen_base::replen_provider::{
//!     Capability, CapabilityTable, CompatibleProvider, Conversation, ScriptedTransport,
//! };
//!
//! let body = concat!(
//!     "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
//!     "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
//!     "data: [DONE]\n\n",
//! );
//! let provider = CompatibleProvider::new(
//!     ScriptedTransport::once(body),
//!     "https://example/v1",
//!     CapabilityTable::new().with("model", Capability::reference()),
//! );
//! let ledger = Ledger::new(PoolConfig::new(4, 100_000)?);
//! let clock = FakeClock::zero();
//! let who = Attribution::new(
//!     SessionId::parse("sess_0000000000000000000000000a")?,
//!     "implementer",
//! )?;
//!
//! let agent = Agent::new(&provider, &ledger, &clock, who, "model");
//! let mut conversation = Conversation::new();
//! conversation.user("say hello");
//! let run = agent.run(&mut conversation)?;
//!
//! assert_eq!(run.text(), "hello");
//! assert!(run.stop().is_answer());
//! assert_eq!(run.turn_count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod agent;
pub mod cancel;
pub mod clock;
pub mod context;
pub mod error;
pub mod harness;
pub mod limits;
pub mod retry;
pub mod run;
pub mod schema;
pub mod sink;
pub mod testing;
pub mod tools;

pub use crate::replen_context::ModulePrompt;
pub use agent::{Agent, KEEP_RUNNING_PROMPT, ONE_TURN, explicit_stop_command};
pub use cancel::Cancel;
pub use clock::{Clock, FakeClock, Millis, SystemClock};
pub use context::Context;
pub use context::ContextLimits;
pub use error::TurnError;
pub use limits::{Limit, Limits, StopReason};
pub use retry::{Classification, RetryPolicy, RetryPolicyError, Waiter, classify};
pub use run::{CompactionRecord, CompileRecord, RequestUsage, Run, SummarySpend, TurnRecord};
pub use schema::SchemaError;
pub use sink::{NoSink, Sink};
pub use tools::{NoTools, ToolError, ToolOutput, ToolRequest, Tools};
