//! Behavioural evals: what the agent did, not what it said.
//!
//! `SPEC.md` section 4 makes replay a correctness property and section 12 makes
//! the offline gate run with no model and no network. This crate is the suite
//! that checks the *turn loop* against both: every eval drives the real
//! [`crate::replen_agent::Agent`] over a recorded provider, a fixture workspace and a
//! fixed clock, and asserts on the sequence of actions the loop took - which
//! tools it dispatched, in what order, with what result, and why it stopped.
//!
//! # One surface, not a second harness
//!
//! There is no eval-only agent. [`runner`] builds the same
//! [`crate::replen_agent::Agent`] the daemon runs, with [`crate::replen_agent::Limits`],
//! [`crate::replen_budget::Ledger`], [`crate::replen_agent::Cancel`] and [`crate::replen_agent::Tools`] as the
//! real seams. An eval that passes here is evidence about the shipped loop, and
//! a regression in that loop is what turns an eval red. A second harness beside
//! `replen-agent` would prove only that the second harness works.
//!
//! # What an eval asserts
//!
//! An [`scenario::Expect`] is a statement about the action trace
//! ([`tools::Step`]) or about the run's own record ([`runner::Outcome`]): a tool
//! was called, calls happened in an order, a call carried named arguments
//! ([`scenario::Expect::CalledWith`]), a call was refused with a named error
//! code, the run stopped for a named reason, or the answer names a fact the
//! fixture put in front of the model. An eval is never a string match on the
//! model's prose, because a suite that asserts prose passes when the model is
//! lucky and fails when it is paraphrased.
//!
//! A task outcome is checkable without a model: [`scenario::Expect::File`]
//! reads the fixture workspace after the run, so "the edit applied these bytes"
//! and "the tests pass" are facts about the tree, not about a model's claim.
//!
//! # Determinism
//!
//! The provider is a recorded transcript replayed through the real adapter, the
//! clock is [`runner::EvalClock`] (advanced only by a fixture tool), the
//! workspace is a fresh `crate::replen_testkit::TempWorkspace`, and the script carries
//! fixed token counts. The suite therefore produces the same [`report::Report`]
//! twice on any machine; `tests/guards.rs` runs it twice and compares.
//!
//! Every test in `crates/replen-evals/tests` is the **mock half**. The live half -
//! a comparison of two models over the same suite - is a separate, recorded run
//! and is described in `evals/README.md`; nothing here reaches a provider.
//!
//! # Two tiers, and a vector
//!
//! [`scenario::Tier::Fast`] is the subset that runs on every commit;
//! [`scenario::Tier::Full`] is the whole set, run nightly. A [`report::Report`]
//! is a vector of [`report::EvalResult`], one per eval, each with its own
//! checks and its own measured numbers. There is no composite score: a score
//! lets one broken eval hide behind the green ones, and it can be gamed by
//! deleting the case that fails. A failing eval keeps its trace and its counts,
//! so the reader sees what the run did rather than only that it failed.
//!
//! # Each eval names a component
//!
//! [`scenario::Eval::component`] is the harness component the eval guards, such
//! as `replen-agent::limits`. [`suite::validate`] refuses a suite where an eval
//! names none, so a red eval points at a crate rather than at "the agent".

#![deny(missing_docs)]

pub mod analyst;
pub mod catalogue;
pub mod expect;
pub mod improve;
pub mod provider;
pub mod report;
pub mod runner;
pub mod scenario;
pub mod suite;
pub mod tools;
