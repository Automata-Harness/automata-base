//! The plan store, its schema and validation.
//!
//! The plan is the todo list, and it is validated like a build graph. A plan
//! with a cycle, an empty acceptance list or an unknown dependency is refused
//! before any work is scheduled, because a bad plan wastes every lane that
//! starts from it.
//!
//! # The four states, and everything else
//!
//! `INDEX.md` section "Item states" is the authority, and this crate is that
//! section made executable:
//!
//! ```text
//! open --start--> in-progress --report(commit)--> in-review --merge(green)--> closed[done]
//!   ^                  |                               |
//!   |                  +--report(blocked)--> open       +--review(fail)--> in-progress
//!   |
//!   +--close(cancelled|superseded)--> closed
//! ```
//!
//! Exactly four states, and no fifth. **Readiness is derived**, never stored:
//! [`Plan::readiness`] walks the dependencies on every call, because a stored
//! `ready` is a cache that goes stale the moment a dependency changes.
//! Everything else is a field, and [`validate()`] refuses the combinations that
//! mean a transition forgot to clear something:
//!
//! - an `outcome` on a non-closed item;
//! - a `verdict` outside `in-review`;
//! - an `in-review` item without a `commit`;
//! - an `in-progress` item without a `worktree`;
//! - an `open` item still naming a worktree.
//!
//! A stale field is a transition bug made visible, so it fails validation
//! rather than being quietly ignored.
//!
//! # The two doors
//!
//! [`Plan::apply`] is the only way an item changes. It checks the actor, builds
//! the result, validates the *whole* plan as it would be, and only then keeps
//! it; the change it returns is the event - actor, before, after - which the
//! caller persists wherever it persists events. [`Plan::from_toml_str`] is the
//! other door: it reads a document a human may have edited, and everything that
//! is wrong with it is either refused while parsing or found by [`validate()`].
//!
//! # The Plan agent's surface, and the Orchestrator's
//!
//! [`tools::Tools`] is the Plan agent's whole surface: `create`, `update`,
//! `estimate`, `supersede`, `cancel`, `list` and `show`. No tool there can move
//! an item between states - not because a guard refuses it, but because the only
//! commands the surface can build are `Create` and `Revise`, and both are
//! content operations. `cancel` and `supersede` express *intent*
//! ([`tools::Intent`]) and the Orchestrator decides whether to drive the close,
//! because withdrawing an item the owner wrote needs the owner's answer first.
//!
//! That answer is read from [`WorkItem::creator`], which is set once at creation
//! and never revised. It has no default: a document that omits it parses, and
//! [`validate()`] refuses the item, because a silent default would be a human gate
//! that opens itself.
//!
//! # What this crate is not
//!
//! It has no clock, no socket, no database and no model call, and it takes no
//! dependency that would give it one. `replen-store` and `replen-events` are
//! deliberately absent: the plan is validated in a test with nothing running,
//! and the mapping from [`ItemChange`] into the log's payloads belongs to the
//! item that writes them. Three checks name a decision this crate cannot make,
//! and each says where the decision actually lives:
//!
//! | Check | Here | Elsewhere |
//! |---|---|---|
//! | skills resolvable | is the name known to the [`SkillCatalog`] handed in | S5.1 owns the catalog |
//! | model criteria routable | the request has a shape | P1.3 owns the routing |
//! | budget feasible | the declaration is non-negative and fits the ceiling | A6.8 admits, P1.4 does the arithmetic |
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::{ItemId, PlanId};
//! use replen_base::replen_plan::{
//!     Command, Creator, Effort, Glob, KnownSkills, ModelCriterion, Plan, PlanName, Role, Size,
//!     WorkItem,
//! };
//!
//! let plan_id = PlanId::parse("plan_0000000000000000000000000a")?;
//! let mut plan = Plan::new(plan_id, PlanName::parse("m6")?, 100);
//!
//! let item = WorkItem::new(
//!     ItemId::parse("item_0000000000000000000000000a")?,
//!     plan_id,
//!     "the first item",
//! )
//! .with_creator(Creator::Plan)
//! .with_acceptance(["cargo test -p replen-plan --locked"])
//! .with_scope([Glob::parse("crates/replen-plan/**")?])
//! .with_criteria([ModelCriterion::Role])
//! .with_size(Size::L)
//! .with_effort(Effort::High)
//! .with_reserve(10);
//!
//! let change = plan.apply(
//!     Command::Create {
//!         actor: Role::Plan,
//!         item,
//!     },
//!     &KnownSkills::empty(),
//! )?;
//! assert!(change.before.is_none());
//! assert_eq!(plan.len(), 1);
//! assert_eq!(plan.ready_set().len(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod error;
pub mod estimate;
pub mod event;
pub mod export;
pub mod glob;
pub mod item;
pub mod plan;
pub mod state;
pub mod tools;
pub mod validate;
pub mod workflow;

pub use error::{FormatError, Refusal};
pub use estimate::{Adjustment, Baseline, Estimate, MAX_ADJUSTMENT_STEPS, baseline};
pub use event::{Close, Command, Gate, ItemChange, Operation, Trigger};
pub use export::export_dir;
pub use glob::matches;
pub use item::{
    BranchName, CommitSha, ExclusiveKey, Finding, Glob, ModelCriterion, PlanName, ShapeError,
    SkillRef, WorkItem, WorktreePath,
};
pub use plan::{Cycle, Plan, authority};
pub use state::{
    Block, BlockKind, Creator, Effort, ItemState, Kind, Outcome, Readiness, Role, Size, Verdict,
    VocabularyError,
};
pub use tools::{
    Board, Draft, Estimated, Filter, Intent, Listing, Revision, Shown, Standing, Supersede, Tools,
};
pub use validate::{Check, KnownSkills, SkillCatalog, Violation, Violations, validate};
pub use workflow::{
    Action, ActionIndex, ActionKind, AgentAction, AgentEvidence, Answer, ArtifactName, Condition,
    Edge, EdgeName, EdgeVerdict, FieldName, GateAction, GateResult, HumanAction, NODE_KINDS, Node,
    NodeId, NodeKind, Predicate, Report, ScriptAction, WORKFLOW_SCHEMA, Workflow, WorkflowError,
    WorkflowName, WorkflowVocabulary, can_run_gate, can_yield_verdict,
};
