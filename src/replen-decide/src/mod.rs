//! Decision requests, proposals and their validator.
//!
//! This crate is the boundary between deterministic code and the model, and
//! `SPEC.md` section 4 states the invariant it enforces:
//!
//! > The LLM never mutates state. It emits a `Proposal`; a validator checks
//! > preconditions, policy, permissions, budget, schema and invariants; the
//! > runtime applies it as an event.
//!
//! # The cycle
//!
//! ```text
//! ladder (replen-policy)  ->  determined?  ->  validate  ->  applied
//!        |
//!        +-> refused                 ->  rejected
//!        +-> needs a model           ->  requested
//!                                          |
//!                             proposal  <---+-->  no model?  ->  default action
//!                                 |
//!                             validate: all six checks, every violation
//!                                 |
//!                    accepted  ->  applied
//!                    refused   ->  retry, bounded; exhausted -> escalated
//! ```
//!
//! Four types carry it: [`DecisionRequest`](crate::replen_policy::DecisionRequest) is what a model is told,
//! [`Proposal`] is what it may answer, [`Validator`] is what checks the answer,
//! and [`Engine`] is the loop. [`DecisionEvent`] is every step, because a
//! decision that is not in the log did not happen.
//!
//! # The three properties this crate is tested on
//!
//! 1. **Every violation, not the first.** A rejection lists all six checks that
//!    failed, so one retry can fix them all.
//! 2. **Replay never calls the model, and cannot be built to.** There is no
//!    mode argument and no `is_live` flag: [`Engine::live`] accepts only a
//!    [`LiveSource`] and [`Engine::replay`] accepts only a [`Recorded`], and
//!    [`ProposalSource`] is sealed so no third implementation can exist. Wiring
//!    a replay to a model is a compile error, not a refusal somebody has to
//!    remember to check. A missing recording is [`DecisionError::NotRecorded`],
//!    never a model call.
//! 3. **Every request has a default.** [`DecisionRequest::builder`](crate::replen_policy::DecisionRequest::builder) takes it as
//!    a positional argument, so a request that cannot name a fallback cannot be
//!    built, and an unreachable model yields the default rather than a
//!    deadlock.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_decide::{Engine, Recorded, RetryBudget, Validator};
//! use replen_base::replen_policy::{
//!     ActionName, ActionSpec, Context, Event, PolicySet, Rule, RuleThen, Tag, Target, When,
//! };
//!
//! let spec = ActionSpec::new(ActionName::parse("tool.read")?);
//! let rule = Rule::new(
//!     "reads are allowed",
//!     When::Kind(Tag::parse("tool.requested")?),
//!     RuleThen::Determine(spec.act(Target::parse("crates/replen-decide")?)),
//! );
//! let policies = PolicySet::new().with(rule);
//! let validator = Validator::new();
//! // A replay engine takes a recording and nothing else.
//! let recording = Recorded::new();
//! let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
//!
//! let event = Event::new(Tag::parse("tool.requested")?);
//! let decision = engine.run(&Context::default(), &event)?;
//! // A rule answered, so the transcript is a validation and an action: no
//! // request, no proposal, and no model.
//! assert_eq!(decision.events().len(), 2);
//! assert!(!decision.asked_model());
//! assert_eq!(engine.mode(), replen_base::replen_decide::Mode::Replay);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod engine;
pub mod event;
pub mod proposal;
pub mod source;
pub mod validate;

pub use engine::{
    Decision, DecisionError, Engine, MAX_RETRIES, Mode, RetryBudget, RetryBudgetError,
};
pub use event::{DecisionEvent, KNOWN_KINDS, Proposed, Rejected, ValidatedBy, Validation, kinds};
pub use proposal::Proposal;
pub use source::{
    Attempt, LiveSource, ProposalError, ProposalModel, ProposalSource, Recorded, Recorder,
};
pub use validate::{
    Precondition, Requirement, Review, Validated, Validator, Violation, Violations,
};
