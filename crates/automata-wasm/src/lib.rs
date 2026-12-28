//! The WASM component host and its host functions.
//!
//! An addon is a WebAssembly component that imports `wit/host.wit` and
//! exports one of the four addon interfaces. The host compiles it with
//! wasmtime's component model, gives it exactly the functions in `host.wit`,
//! and gives it nothing else: no WASI filesystem, no WASI sockets, no clock and
//! no process import. A component that imports anything outside the world's
//! interface fails to instantiate, which is a stronger statement than a rule
//! that refuses ambient access at call time.
//!
//! # The four limits
//!
//! Every run has a fuel budget, a linear-memory ceiling, a wall-clock deadline
//! and an output budget. Fuel is wasmtime's own counter; memory is a
//! [`StoreLimits`](wasmtime::StoreLimits) on the store; the wall clock is
//! wasmtime's epoch interruption, driven by a watchdog thread; output is
//! counted by the host functions themselves. A limit is a typed refusal when a
//! host function can still return one, and a trap when execution has to stop.
//! Either way the addon is marked failed, reported, and the next call refuses
//! without running it - the daemon stays up.
//!
//! # What is not here
//!
//! The registry (`automata-addons`) decides which component may load and which
//! capabilities its manifest declares. This crate is the runner that receives
//! an already-vetted component and a [`Grant`], and it intersects that grant
//! with what each host function needs. It does not install, pin or hash an
//! addon; it does not write an addon's state back into `.automata/addons.toml`.

#![deny(missing_docs)]

pub mod error;
pub mod grant;
pub mod host;
pub mod limits;
pub mod run;
pub mod tool;

pub use error::WasmError;
pub use grant::{Grant, HostCapability};
pub use host::{AddonCall, WasmHost};
pub use limits::{LimitKind, Limits};
pub use run::{
    EventRecord, Failure, FailureKind, LogLevel, LogRecord, Refusal, RunReport, RunResult,
    RunStatus, ToolCallRecord, ToolFailure,
};
pub use tool::{StaticTools, ToolHost};
