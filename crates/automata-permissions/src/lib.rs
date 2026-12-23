//! Actions, resources, scopes and rule resolution.
//!
//! One model for file, process, network, MCP, skill, plan, agent, budget,
//! secret and kernel permissions, with an explainable decision. `docs/permissions.md`
//! states the contract; this crate makes it a function.
//!
//! # The shape
//!
//! - [`Action`] is a closed set of thirty-four names, each with a
//!   [`ResourceKind`] it must be checked with and an
//!   [`ActionClass`] whose default answers when no rule matched.
//! - [`Resource`] is what the action is asked about, normalized: a path is
//!   canonical and inside the root, a command is a program and argv, a network
//!   target is scheme, host, port and path, an MCP target is server and tool.
//! - [`Rule`] is an action, a [`Pattern`], a [`Decision`] and a [`Scope`]. It is
//!   data, so it serializes into an event and replays into the same decision.
//! - [`Policy`] is one scope's rules. [`Broker`] holds all of them plus any
//!   [`Grant`] a human answered with, and answers a [`Request`]. A scope with no
//!   applicable rule has no opinion; the class default applies once, after
//!   every scope has spoken, so adding a layer can only raise the meet.
//!
//! # Resolution, in one paragraph
//!
//! Inside a scope, one rule beats another only when the set it governs is a
//! strict subset of the other's: then it is the more specific rule and it
//! answers. "Strict subset" is [`Containment`]'s job, and it is three-valued -
//! proven yes, proven no with a witness, or undecided - so a rule is dominated
//! only by a *proven* containment, and anything undecided is a tie. Two rules
//! that govern the same set, or neither of which contains the other, are tied,
//! and a tie is settled by the meet - `deny` beats `ask` beats `allow`. Nothing
//! is ordered by how a pattern is spelled, and nothing is ordered by what the
//! relation merely fails to decide: four attempts at the first mistake and one
//! at the second are why this paragraph is this long. Across scopes the answers
//! are met, not ordered: `ADR-0003` rule 1 says the effective decision is the
//! most restrictive of every applicable scope, so a narrower scope can only
//! restrict. If no rule applied anywhere, the action class's default answers -
//! and the default is never "allow because nothing said otherwise".
//!
//! Two refusals come from the action rather than from a rule, because they are
//! about who is asking: an action that only a human may perform is denied to
//! every non-human principal before any rule is read, and `git.push` stays
//! denied until a [`Grant`] names that remote.
//!
//! # `explain`
//!
//! [`Explanation`] carries the effective decision, the rule that produced it,
//! every rule that was considered and why it lost, the class default, and the
//! grant when one applied. That is the difference between "denied" and
//! "denied by `.git/**` in the workspace policy, and the global allow it beat
//! was less specific": the second one teaches.
//!
//! ```
//! use automata_permissions::{Action, Broker, Consumed, Decision, Pattern, Policy, Rule, Scope};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // The root must exist: a broker resolves it once, at construction, and
//! // compares against that value for the rest of its life. The guard puts it
//! // under `/tmp/opencode` and removes it at the end of the example, raising
//! // rather than leaving it behind.
//! let root = automata_testkit::TempDir::new("permissions-doc")?;
//!
//! let policy = Policy::build(
//!     Scope::Workspace,
//!     vec![Rule::new(
//!         Action::FsWrite,
//!         Pattern::glob(".git/**")?,
//!         Decision::Deny,
//!         Scope::Workspace,
//!     )],
//! )?;
//! let broker = Broker::new(root.path())?.with_policy(policy);
//! let explanation = broker.check("fs.write", ".git/config", 0, &Consumed::none());
//! assert_eq!(explanation.decision(), Decision::Deny);
//! assert_eq!(explanation.code(), Some("permission.denied"));
//! # Ok(())
//! # }
//! ```
//!
//! # What this crate is not
//!
//! It is not the containment boundary. The boundary is the landlock ruleset
//! plus this broker in front of every tool call, and a broker that is not
//! called confines nothing. It also does not parse `permissions.toml`: the
//! `toml` dependency belongs to `automata-config`, and the rules arrive here as
//! data. It does not read a clock, so expiry is decided from an `at_ms` the
//! caller supplies, and it does not wait for an answer, so an `ask` is a
//! [`Question`] value rather than a prompt.
//!
//! Two declared dependencies are unused by design. `automata-core` and `automata-errors`
//! are declared by the census (`scripts/scaffold.py`) before the crate's first
//! item writes code; the shared id set and the error taxonomy land in their own
//! items, and `automata-secrets` has the same shape. `PermissionError::code` already
//! returns the codes `docs/errors.md` declares, so the mapping is a call when
//! the taxonomy arrives, not a rewrite.

#![deny(missing_docs)]

pub mod action;
pub mod asker;
pub mod broker;
pub mod decision;
pub mod error;
pub mod improver;
pub mod pattern;
pub mod policy;
pub mod principal;
pub mod question;
pub mod request;
pub mod resource;
pub mod rule;
pub mod scope;

pub use action::{Action, ActionClass};
pub use asker::{PermissionAsker, PermissionOutcome};
pub use broker::{Authority, Broker, Explanation};
pub use decision::Decision;
pub use error::PermissionError;
pub use pattern::{Containment, Pattern, Shape};
pub use policy::{Candidate, CandidateOutcome, Combined, Policy, Resolution};
pub use principal::Principal;
pub use question::{Answer, Consumed, Grant, Lifetimes, Question};
pub use request::Request;
pub use resource::{
    CommandResource, McpTarget, NetworkTarget, PathResource, Resource, ResourceKind,
};
pub use rule::Rule;
pub use scope::Scope;
