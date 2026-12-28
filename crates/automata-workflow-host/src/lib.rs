//! The production workflow host shared by the daemon and `automata run`.
//!
//! There is one host type, [`WorkflowHost`], and one entry point that loads,
//! gates and executes a document, [`execute`]. The daemon reaches the type
//! through `crates/automata-daemon/src/workflow_host.rs`, which re-exports this
//! crate and declares no second type; `automata run --workflow <name> --item <id>`
//! builds the same type and starts the graph after its trust refusal and
//! before its turn loop.
//!
//! # The dependency direction
//!
//! `automata-daemon -> automata-workflow-host` and `automata-cli -> automata-workflow-host`. This
//! crate links `automata-orchestrator`, `automata-agent`, `automata-provider`, `automata-budget`,
//! `automata-config`, `automata-core`, `automata-kernel`, `automata-plan`, `automata-proto`,
//! `automata-questions`, `automata-roles` and `nix`; none of them links the daemon or the
//! CLI, so there is no cycle. The census row in `scripts/scaffold.py` is the
//! declaration and `python3 scripts/scaffold.py --check` keeps the manifests
//! equal to it.
//!
//! # One host, one writer
//!
//! The executor is the only writer of run state: it enters a node, runs its
//! actions and chooses the transition. This crate supplies the effects an
//! executor cannot perform itself, and [`WorkflowHost::record_workflow_line`]
//! is the one write the host makes besides them: the item's
//! `workflow: <name>@<hash>` line. [`execute`] writes that line before the
//! first action, so the command that starts a graph never writes it, and a
//! graph that could not record its identity refuses instead of running.

mod host;
mod run;

pub use host::*;
pub use run::{Completed, Loaded, board_root, execute, load, vocabulary};
