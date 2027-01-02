//! Policies: the rung ladder before any model is asked.
//!
//! `SPEC.md` section 4 states the rule this crate exists to enforce: *a decision
//! that a function can compute is never given to a model.* The ladder has five
//! rungs, in this order, and this crate makes the order a type:
//!
//! | Rung | Mechanism | Answers with |
//! |---|---|---|
//! | 1 | rule or lookup | [`Outcome::Determined`], or [`Outcome::Rejected`] |
//! | 2 | algorithm | a determined action, or a rejection |
//! | 3 | deterministic heuristic | a determined action |
//! | 4 | model proposal, typed and validated | [`Outcome::NeedsLlm`] |
//! | 5 | human decision | [`Outcome::NeedsHuman`] |
//!
//! A [`PolicySet`] files every policy by the [`Rung`] it claims, walks the
//! rungs in order, and stops at the first answer that is not
//! [`Outcome::Undecided`]. A rung that declines costs nothing, so adding a rule
//! can never change what a rung above it decides.
//!
//! # What this crate is not allowed to do
//!
//! It has no clock, no socket, no filesystem and no randomness, and it takes no
//! dependency that would give it one. A decision is a function of a [`Context`]
//! and an [`Event`], which is what makes it reproducible: the same two inputs
//! yield the same answer, twice. An identifier that has to be unique therefore
//! arrives as an argument ([`RequestId`]) and never from a generator here.
//!
//! The model never mutates state. A rung either determines an action - and the
//! caller writes it as an event - or hands a [`DecisionRequest`] to the model,
//! whose answer is a proposal that a validator checks before anything happens.
//! The request carries a mandatory default action, so "no model available" is a
//! decision rather than a deadlock.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_policy::{
//!     ActionName, ActionSpec, Context, Event, PolicySet, Rule, RuleThen, Tag, Target, When,
//! };
//!
//! let spec = ActionSpec::new(ActionName::parse("tool.read")?);
//! let rule = Rule::new(
//!     "reads are always allowed",
//!     When::Kind(Tag::parse("tool.requested")?),
//!     RuleThen::Determine(spec.act(Target::parse("crates/replen-core")?)),
//! );
//! let ladder = PolicySet::new().with(rule);
//!
//! let event = Event::new(Tag::parse("tool.requested")?);
//! assert!(!ladder.decide(&Context::default(), &event).is_undecided());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod action;
pub mod check;
pub mod event;
pub mod name;
pub mod outcome;
pub mod policy;
pub mod request;
pub mod state;

pub use action::{Action, ActionSpec, AllowedActions, MAX_TARGET_LEN, Target, TargetError};
pub use check::Check;
pub use event::Event;
pub use name::{ActionName, EvidenceId, MAX_NAME_LEN, NameError, RequestId, Tag};
pub use outcome::{Outcome, Question, Reason, Ruling, Rung};
pub use policy::{FnPolicy, HumanRung, ModelRung, Policy, PolicySet, Rule, RuleThen, When};
pub use request::{Constraint, DecisionRequest, Evidence, RequestBuilder, RequestError};
pub use state::{Budget, Context, Permissions, State};
