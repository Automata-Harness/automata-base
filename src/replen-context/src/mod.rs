//! The context compiler: every request, assembled from parts with budgets.
//!
//! # What this crate is for
//!
//! A request is not a string. It is instructions, a tool surface, a skills
//! catalog, a plan, retrieved code, retrieved prose, this turn's activated
//! skill bodies, a transcript, this turn's tool results and the file slices the
//! agent asked for, all competing for one token budget. This crate decides what
//! fits, in what order, and tells the caller what it had to leave out.
//!
//! `SPEC.md` section 6 lists the mechanisms this implements: stable prefix
//! ordering and per-provider cache markers (5), a skills catalog of a name and
//! a description (12), and graph retrieval rather than whole files (10). The
//! one it depends on hardest is section 4's determinism rule - *a decision that
//! a function can compute is never given to a model* - because the decision
//! here is what the model gets to read, and it is made by a function.
//!
//! # Three properties, and where each is kept
//!
//! 1. **The budget is respected, exactly.** A compiled request never exceeds
//!    its budget, and it does not waste it either: [`CompileReport::used`] is
//!    the sum of the sections and is exactly the meter's count of
//!    [`Compiled::text`], so the arithmetic is the bytes and not an estimate of
//!    them. `tests/budget.rs` asserts both bounds.
//! 2. **Compilation is deterministic.** The same state produces the same bytes:
//!    no map iteration, no clock, no randomness, no floating point.
//!    `prefix_is_byte_stable` compiles twelve append-only turns and asserts the
//!    stable prefix never moves and every boundary is a hit at the same
//!    position on the next turn; `compiling_twice_is_identical` compiles one
//!    state twice.
//! 3. **A section that does not fit is reported.** Every section has a
//!    [`SectionReport`] whether it was cut or not, and one that lost content
//!    names the section, the policy that was configured, the policy that ran,
//!    and what was withheld. The precedent is `replen-index`'s `PassReport`: a
//!    loss nobody can see is a loss nobody can fix.
//!
//! # The shape of a request
//!
//! ```text
//! replen-context/2
//! --- system ---
//! ...the operator's instructions...
//! --- tools ---
//! tool repl: Run Python against the native capability surface.
//! --- repl ---
//! ### ai.fs
//! Namespace: ai.fs
//! ...
//! --- skills ---
//! skill context-engineering: Sectioning, clearing and compaction.
//! --- plan ---
//! M1 / P1.6 / context compiler
//! ```
//! then, as separate messages, the transcript and the fenced data. The stable
//! five sections are one system message, the transcript follows it directly,
//! and the volatile sections (`retrieval`, `activated skills`, `artifacts`)
//! come last.
//!
//! Three cache boundaries follow that order: one after the system message, one
//! after the last transcript message, and, when the transcript is long enough,
//! older anchors inside it, so a burst of new messages cannot outrun the
//! provider's lookback. The rolling boundary is the point: an append-only
//! conversation writes it on one turn and reads it on the next, which is where
//! the 4x-7x input saving `SPEC.md` section 6 mechanism 5 claims actually
//! comes from. `compile.rs` states the residual - compaction rewrites the
//! transcript on purpose, and a five-minute TTL can expire while a slow cell
//! runs.
//!
//! # Data is fenced, and the fence is structural
//!
//! Retrieved code and artifacts come from files, and a file may contain a line
//! that looks like a section header, a role tag or a fence marker. Every data
//! line is therefore indented two spaces inside `<<<DATA` ... `DATA>>>`, both of
//! which are recognised at column zero. A payload line cannot close the fence
//! and cannot open a header, so the promise - retrieved text cannot be mistaken
//! for system instructions - is a property of the format rather than a filter
//! over strings somebody thought of.
//!
//! # What is not here
//!
//! Compaction is [`compact`]'s: this crate refuses a request that cannot hold
//! its required sections, and deciding what to forget is a caller's decision -
//! [`Compactor`] makes it, in that order, and records it.
//! Retrieval and fusion are `replen-knowledge`'s (`K3.8`): the retrieval section
//! arrives already ranked and the compiler preserves that order, because a
//! second ranking here would be a second answer to "what is relevant" that
//! nothing measures.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_context::{Compiler, DataBlock, Input, Limits};
//!
//! let compiler = Compiler::new(Limits::default())?;
//! let input = Input::new()
//!     .with_system("You are the implementer for P1.6.")
//!     .with_plan("M1 / P1.6 / context compiler")
//!     .with_retrieval(vec![DataBlock::new(
//!         "core:src/store.rs#Store::open",
//!         "pub fn open(path: &Path) -> Result<Store>",
//!     )]);
//!
//! let compiled = compiler.compile(&input)?;
//! assert!(compiled.report().fits());
//! assert!(compiled.text().starts_with("replen-context/2\n--- system ---"));
//! # Ok::<(), replen_base::replen_context::ContextError>(())
//! ```

#![deny(missing_docs)]

pub mod compact;
mod compile;
mod error;
mod fit;
mod limits;
mod outline;
mod report;
mod section;
pub mod skills;
mod tokens;
mod usage;

pub use compact::{
    Boundary, COMPACTION_PROMPT, Compaction, CompactionError, Compactor, Plan, Step,
};
pub use compile::{Compiled, Compiler};
pub use error::{Bound, ContextError};
pub use limits::{DEFAULT_TOTAL, Limits, OverflowPolicy, SectionKind, SectionLimit};
pub use outline::ContextBlock;
pub use report::{CompileReport, DropReason, Outcome, SectionReport};
pub use section::{
    ContextPart, ContextRetention, DataBlock, FORMAT, Input, ModulePrompt, SkillEntry,
};
pub use skills::{CatalogEntry, Selection, SkillCatalog};
pub use tokens::{ByteMeter, IMAGE_TOKENS, Meter, Tokens};
pub use usage::{ContextUsage, SectionUsage};
