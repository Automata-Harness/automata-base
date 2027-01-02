//! Model selection from criteria, with a recorded reason.
//!
//! A request has to reach a model, and when that model is unavailable or
//! refuses, the next one has to be tried - deterministically, with the spend
//! recorded, and without the caller knowing which vendor answered.
//!
//! # The three properties, and where each is kept
//!
//! 1. **Routing is a pure function.** [`Catalog::route`] reads a catalogue and
//!    a [`Criteria`] and answers with a [`Decision`]: the chain in the order it
//!    will be tried, and every candidate that lost with the reason it lost.
//!    There is no clock, no random number, and no hash iteration - the approved
//!    list and each role's list are `Vec`s whose order is the operator's, and
//!    the model map is a `BTreeMap` used only for lookup. The same catalogue and
//!    the same criteria produce the same decision, twice.
//! 2. **A fallback is a spend, not a retry.** [`Cascade`] reserves from the
//!    ledger before it reaches each model and settles at what arrived, so the
//!    second model costs a second reservation. A model whose request never left
//!    the process is released instead, because a refusal that cost nothing must
//!    not be recorded as a spend. This is why the fallback lives here and not in
//!    a [`Provider`](crate::replen_provider::Provider) decorator: a decorator's caller
//!    reserved once, and the decorator would spend twice without saying so.
//! 3. **A refusal is typed.** A model that is not viable is a [`Rejection`]
//!    inside the decision; a chain with nothing viable is
//!    [`RouteError::NoViableRoute`] carrying every rejection; a provider that
//!    fails in a way the next model cannot fix is [`RouteError::Provider`]; a
//!    chain that runs out is [`RouteError::Exhausted`] with one [`Attempt`] per
//!    model tried. Nothing panics and nothing swaps models silently.
//!
//! # The approved order is data
//!
//! `[routing] approved` in the workspace configuration under the marker is the whole
//! fallback policy:
//! most preferred first, and a provider absent from it is never called whatever
//! a role says. The owner's rule - "synthetic first, refuseless second, no other
//! provider is approved" - is therefore a fact about a TOML file, and
//! `tests/fallback.rs` proves the second model is the one tried by moving one
//! line in a fixture rather than by reading a comparison in a function.
//!
//! # No model name in a decision path
//!
//! [`Route`]'s fields are private and its only constructor is
//! [`Catalog::route`], so a route cannot be hand-assembled from a string
//! literal. Every name in a decision came out of the catalogue an operator
//! wrote.
//!
//! # Example
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use replen_base::replen_config::CostTier;
//! use replen_base::replen_routing::{Catalog, Criteria, Entry};
//!
//! let mut models = BTreeMap::new();
//! models.insert(
//!     String::from("main"),
//!     Entry::new(
//!         "main",
//!         replen_base::replen_routing::ModelFacts {
//!             provider: String::from("synthetic"),
//!             model: String::from("a-model"),
//!             context: 200_000,
//!             cost: CostTier::Standard,
//!             languages: vec![String::from("rust")],
//!             vision: false,
//!             max_size: 6,
//!         },
//!     )?,
//! );
//! let mut roles = BTreeMap::new();
//! roles.insert(String::from("implementation"), vec![String::from("main")]);
//! let catalog = Catalog::new(vec![String::from("synthetic")], roles, models);
//!
//! let decision = catalog.route(&Criteria::new("implementation", 3)?.with_language("rust"));
//! assert_eq!(decision.chosen().map(|route| route.model()), Some("a-model"));
//! assert!(decision.explain().contains("synthetic/a-model"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod cascade;
pub mod catalog;
pub mod criteria;
pub mod decision;
pub mod error;

pub use cascade::{
    Attempt, AttemptOutcome, Cascade, Outcome, ProviderSet, Registry, Spend, one_turn,
};
pub use catalog::{Catalog, Entry, ModelFacts, Route};
pub use criteria::{Criteria, MAX_SIZE, MIN_SIZE};
pub use decision::{Decision, Reason, Rejection};
pub use error::RouteError;

pub use crate::replen_config::CostTier;
