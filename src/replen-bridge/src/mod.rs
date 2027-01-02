//! The typed RPC between Python and Rust: the one door, and the schema behind it.
//!
//! The model gets one tool, `repl`, and writes Python. The work it reaches is
//! Rust, behind Python namespaces. This crate is the seam: a call written in a
//! cell has to arrive in Rust, be typed on both sides, go through the determinism
//! check, and come back - as a value or as a refusal the model can act on.
//!
//! Four pieces, and each one exists because a weaker version of it was a place a
//! bug could hide.
//!
//! - [`schema`] is the source of truth. One declaration per capability produces
//!   the descriptor the kernel's registry enforces, the argument check a call
//!   runs, and the Python stub a model completes against. There is no second
//!   description to drift, and [`stub`] regenerates the Python from this one.
//! - [`bridge`] is the door. It owns the only [`CapabilityRegistry`] in the tree,
//!   and `Bridge::call` is the only function that calls `invoke`. A cell that
//!   could reach a native function another way would be a cell whose call skipped
//!   the two-run determinism proof, which is the whole point of `ADR-0002`'s
//!   boundary.
//! - [`error`] is the refusal. `docs/errors.md`'s envelope, field for field, with
//!   the code from a closed set and `retryable` derived from the code's class
//!   rather than set by hand. A refusal that crossed as a string would be a
//!   refusal the model has to read English to act on.
//! - [`capabilities`] is the four capabilities this crate declares itself -
//!   the catalog, its long form, the code catalogue, and `labels.suggest` -
//!   which are enough to exercise the whole route without claiming a subsystem
//!   another item owns. `labels.suggest` lives here only because the stub
//!   generator reads `Bridge::new`; the router and the pinned model stay in
//!   `replen-labels` and `replen-embed`.
//!
//! # The route, once
//!
//! ```text
//! ai.fs.read(path="a.txt")            a cell
//!   -> python/replen_runtime/ai/_bridge.py   one `call` frame
//!   -> replen_base::replen_kernel::supervisor             the cell is blocked
//!   -> Bridge::call                       argument check, deadline, one door
//!   -> CapabilityRegistry::invoke         run twice, compare, memoize
//!   -> the handler                        Rust
//! ```
//!
//! # How the claims are checked
//!
//! - `tests/stub_drift.rs` regenerates the Python from the schema and compares
//!   the bytes with what is committed, so a capability added without regenerating
//!   its stub is a red test.
//! - `tests/typed_error_surface.rs` drives a real cell through a real interpreter
//!   and asserts that a refusal arrives in Python with its code, that a
//!   deterministic capability is proved by two runs, and that a capability which
//!   breaks that declaration is poisoned.
//! - `python/tests/test_ai_bridge.py` parses every module of the `ai` package and
//!   refuses a function whose body is not one bridge call.
//!
//! [`CapabilityRegistry`]: crate::replen_kernel::capability::CapabilityRegistry

pub mod bridge;
pub mod capabilities;
pub mod error;
pub mod runtime_prompts;
pub mod schema;
pub mod stub;

pub use bridge::{Bridge, DeclareError, JobTracker, NativeHandler};
pub use error::{ErrorClass, ErrorCode, ErrorEnvelope};
pub use schema::{ArgumentViolation, CapabilitySchema, Parameter, SchemaError, ValueKind};
pub use stub::GeneratedFile;
