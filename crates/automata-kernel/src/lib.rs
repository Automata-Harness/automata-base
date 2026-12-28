//! The `CPython` supervisor, protocol and artifacts.
//!
//! One [`Kernel`] is one `python -m automata_runtime` process and the frame stream
//! between it and this host. The crate is the seam where a Python cell reaches
//! Rust, so it is also where the harness's boundary rules stop being prose:
//!
//! - **The wire is closed and documented.** [`protocol`] is the frame set, and
//!   `PROTOCOL.md` beside this crate is its specification. Six requests out,
//!   ten events in, no forward-compatible extras: the host and the runtime ship
//!   in one tree, so an unknown kind means one of them is stale.
//! - **A change is visible without the model saying so.** [`display`] is the
//!   typed fact a cell emits instead of a drawing, and the fact a capability
//!   states about the file it just changed. The client draws it; the model
//!   writes no presentation (`ADR-0009`).
//! - **The rail's two facts are produced here, not drawn here.** [`inventory`]
//!   folds each cell's `done` report into the session's REPL inventory - the
//!   names and kinds, never the values - and [`subagents`] is the one table of
//!   live child runs. Each states one display fact, the daemon records it and
//!   the client draws it; a session replayed from its log reproduces both rows
//!   without a live query.
//! - **A cell's bytes are files.** [`artifact`] owns `out/<n>/`, spills a result
//!   too large to travel inline, and refuses a frame that names a file outside
//!   the cell it belongs to. It is also where the digest lives: `out(n)` names a
//!   cell's files, a bounded tail is what the reply carries instead of the
//!   bytes, and a bounded slice at an offset is how a caller reads past it. No
//!   method in this crate returns a whole file, because a whole file is what
//!   `SPEC.md` section 6 exists to keep out of a context window. The retention
//!   rule for the run-named files a session writes beside `out/` -
//!   [`artifact::collect_run_logs`] and [`artifact::RETAINED_RUN_LOGS`] - is
//!   here too, so a writer's crate does not carry a second copy of it.
//! - **A deterministic capability is proved, not declared.** [`capability`]
//!   runs a deterministic capability twice on its first invocation and refuses
//!   one whose two runs disagree. `ADR-0002` says a decision a function can
//!   compute is never given to a model; this is the module that keeps a cell's
//!   capability calls on the right side of that line.
//! - **Containment is not here.** The import policy, the audit hook and the
//!   interpreter's own restrictions are guardrails against accident. The
//!   boundary is Landlock and the permission broker (`automata-sandbox`,
//!   `automata-permissions`, and the launcher R2.8 fills into
//!   [`process::SpawnSpec`]). Nothing in this crate claims otherwise.
//!
//! # The pieces, in the order a session touches them
//!
//! - [`venv`] builds a workspace's environment from a lockfile and verifies it
//!   against that lockfile, so a cell's imports are the ones somebody pinned;
//! - [`process`] decides what a kernel's environment holds and starts it in its
//!   own process group, and runs a one-shot command with the same allowlist and
//!   group for a caller that needs one command rather than a frame stream;
//! - [`journal`] records the process before it serves, so a kernel whose daemon
//!   was killed can be found and ended by the next one;
//! - [`protocol`] is the frame set and [`supervisor::Kernel`] the loop that
//!   reads it;
//! - [`artifact`] is where the bytes land;
//! - [`capability`] is what a cell may call, and the determinism ledger behind
//!   it.
//!
//! The runtime on the other side of the wire is `python/automata_runtime`: it serves
//! the same frames, keeps one namespace between cells, and can write that
//! namespace to a file and read it back after the process it lived in is gone.
//!
//! # Platform
//!
//! Linux. The crate uses `/proc` for a process identity and a process group for
//! teardown, and `SPEC.md` section 1 puts macOS and Windows out of scope for v1.

pub mod artifact;
pub mod capability;
pub mod deadline;
pub mod display;
pub mod inventory;
pub mod journal;
pub mod process;
pub mod protocol;
pub mod subagents;
pub mod supervisor;
pub mod transport;
pub mod venv;
pub mod xid;

pub use artifact::{
    AUDIT_LOG, ArtifactRef, ArtifactStore, CellArtifacts, CellPaths, Collected, CollectedRuns,
    Digest, RETAINED_RUN_LOGS, RunLogName, SessionDir, SessionFile, TAIL_CAP_BYTES, Tail,
    collect_run_logs,
};
pub use capability::{
    CallCancels, CallContext, CallHost, CapabilityDescriptor, CapabilityRegistry, Determinism,
};
pub use deadline::{DEFAULT_CELL_TIMEOUT, DEFAULT_READY_TIMEOUT, DEFAULT_SHUTDOWN_GRACE, Deadline};
pub use display::{DISPLAY_KINDS, DisplayFact};
pub use inventory::{Binding as ReplBinding, ReplInventory};
pub use journal::{KernelIdentity, OrphanJournal, ReapOutcome, Signal};
pub use process::{EnvPolicy, Launcher, RunOutcome, RunSpec, SpawnSpec};
pub use protocol::{CellId, CellStatus, Event, KERNEL_PROTOCOL, ProtocolError, Request};
pub use subagents::{Row as SubagentRow, State as SubagentState, SubagentTable};
pub use supervisor::{
    CancelHandle, CellOutcome, CellResult, DrainHow, Kernel, KernelError, Shutdown, StderrNotice,
};
pub use transport::{Transport, TransportError};
pub use venv::{Lock, Requirement, Venv, VenvError, VenvSpec};
