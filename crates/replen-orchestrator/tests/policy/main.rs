//! The orchestrator's policy: the table, the stuck report, the decision set and
//! the seventh layer's graph.
//!
//! One integration target with seven modules, because they share the fixtures in
//! [`support`] and because the crate is tested as a crate: through its public
//! surface, not through its internals.
//!
//! | Module | What it pins down |
//! |---|---|
//! | [`transition`] | every row of the table, every guard, every pair the table does not hold |
//! | [`stuck`] | a board that cannot progress is reported with a reason per item |
//! | [`decision`] | the closed set, the validation, the record, the default |
//! | [`gate`] | the questions only a person may answer |
//! | [`workflow`] | the workflow graph names the same four states as the table |
//! | [`executor`] | the four node kinds, the artifacts, the bounds and the sealed record |
//! | [`golden`] | the shipped board and audit equal dispatch.py over a fixture |
//! | [`no_io`] | the crate reads no clock, file, socket or environment |

mod decision;
mod executor;
mod gate;
mod golden;
mod no_io;
mod stuck;
mod support;
mod transition;
mod workflow;
