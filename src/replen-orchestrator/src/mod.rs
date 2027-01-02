//! The orchestrator's policy: what happens to an item, and who decides it.
//!
//! `SPEC.md` section 4 draws the determinism boundary and states the rule this
//! crate exists to make true: *a decision that a function can compute is never
//! given to a model.* Given the board and an event, this crate says what
//! happens. The model is asked only where no function can answer, and its
//! answer is a value in a closed set that is validated before anything is
//! applied. The orchestrator's correctness is therefore a property of these
//! functions, not of a model.
//!
//! # Three crates, three jobs
//!
//! | Crate | Owns | Does not own |
//! |---|---|---|
//! | [`crate::replen_plan`] | the store: four states, `Plan::apply`, validation, `Trigger`, `authority` | policy |
//! | [`crate::replen_decide`] | the proposal cycle: sealed sources, the retry budget, the validator | what to decide |
//! | this crate | the policy: the table, the guards, the stuck report, the decision set | the store, the cycle |
//!
//! The store is not reimplemented here. Every state change this crate decides is
//! an [`crate::replen_plan::Command`] handed to [`crate::replen_plan::Plan::apply`], which validates
//! the plan it would produce and refuses it if the result would be incoherent.
//! The proposal cycle is not reimplemented either: a model's answer is read out
//! of an [`crate::replen_decide::Proposal`], the strictly parsed type that crate owns.
//!
//! # The module map
//!
//! | Module | Answers |
//! |---|---|
//! | [`transition`] | state, event, guard, next state, effect - and the store command |
//! | [`transition::sealed`] | the three transitions nobody may add, as types that cannot name them |
//! | [`stuck`] | work remains and nothing can run: why, per item |
//! | [`decision`] | the closed set, the request, the validation, the record |
//! | [`gate`] | the questions only a person may answer |
//! | [`workflow`] | the seventh layer: the typed node/edge graph, re-exported |
//! | [`error`] | the typed refusals and their stable codes |
//!
//! # The four properties this crate is tested on
//!
//! 1. **No transition performs I/O.** Every input arrives as an argument: the
//!    item, the event, and a [`Situation`] that carries the board's answers. No
//!    clock, no file, no socket, no environment, no generator. The dependency
//!    list is what the crate *cannot* reach, and the test
//!    `the_crate_reads_no_clock_file_or_socket` is what nobody has added to
//!    what it can.
//! 2. **A graph that cannot progress is reported, with a reason per item.** A
//!    cycle does not produce an empty wave; it produces [`Progress::Stuck`] with
//!    each member naming the cycle it is in. The test
//!    `stuck_state_is_reported_with_a_reason_per_item` fails if the report
//!    degrades to an empty dispatch list.
//! 3. **An invalid decision is rejected, with a reason.** The set is closed in
//!    spelling *and* in meaning: `retry` on an item in review is a member of the
//!    set and is still refused, by [`Veto::NotApplicable`], which names the
//!    decision, the state and why they do not go together.
//!    `an_invalid_decision_is_refused_with_a_reason` is the test.
//! 4. **The default action is explicit.** [`Request::new`] takes the default as
//!    a positional argument and refuses a default outside the offered set, and
//!    [`decide`] with no answer applies that default. A model that never answers
//!    yields a recorded question, not a board that waits.
//!    `no_model_takes_the_default_rather_than_waiting` is the test.
//!
//! # The three transitions nobody may add
//!
//! The table is extensible everywhere except the three transitions that make the
//! board trustworthy: a merge needs a passing verdict from a recorded reviewer, a
//! close needs a merge commit that is an ancestor of `ai/dev`, and a reopen needs
//! a finding and a reviewer. Their rows are [`Sealed`], which has no public
//! constructor, and the surface an extension takes is [`Open`], whose
//! constructor has no value naming `closed`, `merge` or `close`. A bypass is
//! therefore a type error rather than a policy this crate has to notice, which is
//! the shape `crate::replen_roles::ReadOnlyGrant` uses for "the reviewer never writes".
//! `scripts/coord/dispatch.py` implements the same three and names the same
//! conditions, and a test in [`transition::sealed`] holds the two together.
//!
//! # What is a guardrail here, and what is a boundary
//!
//! The [`gate`] module stops the orchestrator from applying an action on its own
//! authority. It is a *guardrail*: it constrains this crate's decisions and
//! nothing else in the process. The boundary - what a process may touch - is the
//! permission broker and landlock, which are other crates' work. Saying
//! otherwise would be the claim `AGENTS.md` forbids.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::ItemId;
//! use replen_base::replen_plan::{BranchName, ItemState, Readiness, WorkItem, WorktreePath};
//! use replen_base::replen_orchestrator::{Event, Situation, step};
//!
//! let id = ItemId::parse("item_0000000000000000000000000a")?;
//! let plan = replen_base::replen_core::PlanId::parse("plan_0000000000000000000000000a")?;
//! let item = WorkItem::new(id, plan, "the first item");
//! let event = Event::Start {
//!     worktree: WorktreePath::parse(format!(
//!         "{}/worktrees/A6.4",
//!         replen_base::replen_core::WORKSPACE_MARKER
//!     ))?,
//!     branch: BranchName::parse("ai/dev-A6.4")?,
//! };
//!
//! let situation = Situation::open(Readiness::Ready);
//! let command = step(&item, &event, &situation)?;
//! // The row's next state, and the command that gets there, are the same fact.
//! assert_eq!(replen_base::replen_orchestrator::row(event.trigger(), item.state)?.to, ItemState::InProgress);
//! assert!(matches!(command, replen_base::replen_plan::Command::Start { .. }));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod decision;
pub mod error;
pub mod gate;
pub mod stuck;
pub mod transition;
pub mod workflow;

pub use decision::{Action, Answer, Decision, DecisionRecord, Judgement, Request, Ruling, decide};
pub use error::Veto;
pub use gate::{Approval, HumanGate, require};
pub use stuck::{Capacity, Progress, Reason, Stuck, Why, assess};
pub use transition::sealed::{Condition, Open, OpenState, OpenTrigger, Seal, Sealed};
pub use transition::{
    BudgetStanding, Creator, Effect, Event, Field, Guard, Row, Situation, open_rows, row, rows,
    sealed_rows, step,
};
