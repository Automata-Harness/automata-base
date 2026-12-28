//! The plan store: schema, validation, transitions, coherence, export and the
//! workflow layer's typed graph.
//!
//! One integration target with seven modules, because they share the fixtures in
//! [`support`] and because the crate is tested as a crate: through its public
//! surface, not through its internals.
//!
//! | Module | What it pins down |
//! |---|---|
//! | [`schema`] | the validation rules, one test per rule |
//! | [`coherence`] | every field/state disagreement the board forbids |
//! | [`transitions`] | the transition table, the actor check, supersession |
//! | [`export`] | the round trip and what a hand-edited document may not say |
//! | [`tools`] | the Plan agent's surface, and what it cannot reach |
//! | [`estimate`] | the baseline, the adjustment and the floor |
//! | [`workflow`] | the typed node/edge graph and the seventh layer's document |
//!
//! The `tools` and `estimate` modules name their tests `tools_...` because that
//! is the prefix the item's evidence greps for, and because a test whose name
//! starts with the surface it tests is a test a reader can find.

mod coherence;
mod estimate;
mod export;
mod schema;
mod support;
mod tools;
mod transitions;
mod workflow;
